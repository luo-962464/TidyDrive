"""Built-in in-app AI analyzer with offline heuristics and user-configured LLM APIs."""

from __future__ import annotations

import json
import os
import re
import time
import urllib.error
import urllib.parse
import urllib.request
import re
from collections import Counter
from pathlib import Path
from typing import Any

from .guardrails import RiskLevel, check_path_safety, is_reparse_point
from .secret_store import SecretStore, mask_secret
from .switchboard import Switchboard
from ..engines.win32_fast_scanner import _iter_win32_entries

AI_PROVIDER_PRESETS: dict[str, dict[str, str]] = {
    "offline": {
        "label": "内置离线特征识别（免 API · 零费用）",
        "base_url": "",
        "model": "builtin-heuristic-v1",
        "note": "不联网、不发任何文件名到外部，通过扩展名、目录位置与结构特征自动判断",
    },
    "deepseek": {
        "label": "DeepSeek (OpenAI 兼容)",
        "base_url": "https://api.deepseek.com/v1",
        "model": "deepseek-chat",
        "note": "填写 DeepSeek API Key 即可直接中文高精度识别",
    },
    "qwen": {
        "label": "通义千问 DashScope (OpenAI 兼容)",
        "base_url": "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "model": "qwen-plus",
        "note": "阿里云百炼 API Key，国内访问速度很快",
    },
    "moonshot": {
        "label": "Kimi / Moonshot (OpenAI 兼容)",
        "base_url": "https://api.moonshot.cn/v1",
        "model": "moonshot-v1-8k",
        "note": "月之暗面 API Key",
    },
    "zhipu": {
        "label": "智谱 GLM (OpenAI 兼容)",
        "base_url": "https://open.bigmodel.cn/api/paas/v4",
        "model": "glm-4-flash",
        "note": "智谱开放平台 API Key（glm-4-flash 轻量快）",
    },
    "openai_compat": {
        "label": "自定义 OpenAI 兼容接口 (OneAPI / SiliconFlow / OpenRouter 等)",
        "base_url": "https://api.openai.com/v1",
        "model": "gpt-4o-mini",
        "note": "兼容所有 /v1/chat/completions 格式的服务商与中转站",
    },
    "gemini": {
        "label": "Google Gemini API",
        "base_url": "https://generativelanguage.googleapis.com/v1beta",
        "model": "gemini-2.5-flash",
        "note": "填写 Google AI Studio API Key",
    },
    "anthropic": {
        "label": "Anthropic Claude API",
        "base_url": "https://api.anthropic.com/v1",
        "model": "claude-3-5-haiku-latest",
        "note": "支持 Claude 官方或兼容 Messages API 代理",
    },
    "ollama": {
        "label": "本机 Ollama 本地大模型（免 Key 离线）",
        "base_url": "http://127.0.0.1:11434",
        "model": "qwen2.5:7b",
        "note": "需本机已启动 Ollama 服务并拉取模型",
    },
}

_OPENAI_COMPAT_PROVIDERS = {"deepseek", "qwen", "moonshot", "zhipu", "openai_compat"}


def mask_api_key(key: str | None) -> str:
    s = (key or "").strip()
    if not s:
        return ""
    if len(s) <= 8:
        return "*" * len(s)
    return f"{s[:4]}{'*' * min(12, len(s) - 8)}{s[-4:]}"


def sanitize_ai_settings(
    ai_cfg: dict[str, Any],
    *,
    secret_store: SecretStore | None = None,
) -> dict[str, Any]:
    """Return a UI/MCP-safe copy of `ai` config with raw API keys stripped."""
    profiles_out: list[dict[str, Any]] = []
    for prof in ai_cfg.get("profiles", []):
        if not isinstance(prof, dict):
            continue
        pid = str(prof.get("id", ""))
        prov = str(prof.get("provider", "offline"))
        base_url = str(prof.get("base_url", ""))
        if secret_store is not None and pid:
            meta = secret_store.get_meta(pid, provider=prov, base_url=base_url)
            has_key = bool(meta.get("has_api_key"))
            masked = str(meta.get("api_key_masked", ""))
            if not has_key and str(prof.get("api_key", "") or "").strip():
                raw_key = str(prof.get("api_key", "") or "").strip()
                has_key = True
                masked = mask_api_key(raw_key)
        else:
            raw_key = str(prof.get("api_key", "") or "")
            has_key = bool(raw_key.strip())
            masked = mask_api_key(raw_key)
        profiles_out.append(
            {
                "id": pid,
                "name": str(prof.get("name", "")),
                "provider": prov,
                "base_url": base_url,
                "model": str(prof.get("model", "")),
                "api_key": "",
                "has_api_key": has_key,
                "api_key_masked": masked,
            }
        )
    return {
        "enabled": bool(ai_cfg.get("enabled", True)),
        "active_profile_id": str(ai_cfg.get("active_profile_id", "builtin_offline")),
        "send_filenames": bool(ai_cfg.get("send_filenames", True)),
        "timeout_sec": float(ai_cfg.get("timeout_sec", 25)),
        "profiles": profiles_out,
    }


def resolve_active_profile(
    ai_cfg: dict[str, Any],
    profile_id: str | None = None,
    *,
    secret_store: SecretStore | None = None,
) -> dict[str, Any]:
    target_id = profile_id or str(ai_cfg.get("active_profile_id", "builtin_offline"))
    profiles = [p for p in ai_cfg.get("profiles", []) if isinstance(p, dict)]
    picked: dict[str, Any] | None = None
    for p in profiles:
        if str(p.get("id")) == target_id:
            picked = dict(p)
            break
    if picked is None and profiles:
        picked = dict(profiles[0])
    if picked is not None:
        if secret_store is not None:
            pid = str(picked.get("id", ""))
            vault_key = secret_store.get_secret(
                pid,
                provider=str(picked.get("provider", "")),
                base_url=str(picked.get("base_url", "")),
            )
            if vault_key:
                picked["api_key"] = vault_key
        return picked
    return {
        "id": "builtin_offline",
        "name": "内置离线特征识别（免 API）",
        "provider": "offline",
        "base_url": "",
        "model": "builtin-heuristic-v1",
        "api_key": "",
    }


def collect_path_profile(
    raw_path: str,
    switchboard: Switchboard,
    *,
    include_filenames: bool = True,
) -> dict[str, Any]:
    """Build a safe, bounded structural fingerprint of a folder/file (never reads file contents)."""
    expanded = os.path.expandvars(raw_path.strip())
    if not expanded:
        raise ValueError("路径不能为空")
    target = Path(expanded)
    if os.name == "nt" and not switchboard.is_drive_allowed(target):
        raise PermissionError(f"路径不在允许盘符范围内: {target}")

    exists = target.exists() or is_reparse_point(target)
    reparse = is_reparse_point(target) if exists else False
    safety_recycle = check_path_safety(target, operation="recycle", risk=RiskLevel.L2)
    safety_migrate = check_path_safety(target, operation="migrate", risk=RiskLevel.L2)

    ext_counts: Counter[str] = Counter()
    ext_bytes: Counter[str] = Counter()
    top_children: list[dict[str, Any]] = []
    markers: set[str] = set()
    total_bytes = 0
    file_count = 0
    dir_count = 0

    if exists and target.is_file() and not reparse:
        try:
            total_bytes = int(target.stat().st_size)
        except OSError:
            total_bytes = 0
        file_count = 1
        ext = target.suffix.lower() or "<无后缀>"
        ext_counts[ext] = 1
        ext_bytes[ext] = total_bytes
    elif exists and target.is_dir() and not reparse:
        try:
            top_entries = _iter_win32_entries(str(target))
        except OSError:
            top_entries = []
        for name, is_dir, is_rep, size_b, _mt in top_entries:
            lname = name.lower()
            if lname in {".git", ".ssh", "package.json", "pyproject.toml", "cargo.toml", "projects", "msg", "filestorage"}:
                markers.add(lname)
            top_children.append(
                {
                    "name": name if include_filenames else f"item_{len(top_children)+1}",
                    "is_dir": is_dir,
                    "is_reparse": is_rep,
                    "size_bytes": size_b,
                }
            )
        top_children.sort(key=lambda c: (int(c["size_bytes"]), 1 if c["is_dir"] else 0), reverse=True)

        # Bounded deep sample (max 4000 nodes / 0.8s)
        stack = [str(target)]
        seen = 0
        started = time.monotonic()
        while stack and seen < 4000 and (time.monotonic() - started) < 0.8:
            cur = stack.pop()
            try:
                children = _iter_win32_entries(cur)
            except OSError:
                continue
            for cname, cis_dir, crep, csize, _cmt in children:
                seen += 1
                if seen > 4000:
                    break
                clower = cname.lower()
                if clower in {".git", ".venv", "node_modules", "msg", "cache", "logs"}:
                    markers.add(clower)
                if crep:
                    continue
                if cis_dir:
                    dir_count += 1
                    stack.append(os.path.join(cur, cname))
                else:
                    file_count += 1
                    total_bytes += csize
                    ext = Path(cname).suffix.lower() or "<无后缀>"
                    ext_counts[ext] += 1
                    ext_bytes[ext] += csize

    top_exts = [
        {"ext": ext, "count": ext_counts[ext], "bytes": ext_bytes[ext]}
        for ext, _ in ext_bytes.most_common(8)
    ]
    return {
        "path": str(target),
        "name": target.name or str(target),
        "exists": exists,
        "is_dir": target.is_dir() if exists else False,
        "is_file": target.is_file() if exists else False,
        "is_reparse": reparse,
        "sampled_bytes": total_bytes,
        "sampled_files": file_count,
        "sampled_dirs": dir_count,
        "top_extensions": top_exts,
        "top_children": top_children[:12],
        "markers": sorted(markers),
        "safety_recycle_allowed": safety_recycle.allowed,
        "safety_recycle_reason": safety_recycle.reason,
        "safety_migrate_allowed": safety_migrate.allowed,
        "safety_migrate_reason": safety_migrate.reason,
    }


_PROTECTED_DOC_EXTS = {
    ".pdf", ".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".wps", ".et", ".dps",
    ".md", ".txt", ".csv", ".json", ".yaml", ".yml", ".xml", ".sql", ".db", ".sqlite",
    ".psd", ".ai", ".dwg", ".dxf", ".prproj", ".aep", ".rp", ".xmind", ".kdbx",
    ".pfx", ".pem", ".key",
}
_PROTECTED_DOC_TOKENS = {
    "doc", "docs", "document", "documents", "contract", "contracts", "bid", "bidding",
    "tender", "finance", "invoice", "project", "projects", "work", "archive", "backup",
    "backups", "合同", "标书", "投标", "文档", "财务", "项目", "资料", "客户", "档案",
}
_CACHE_SEGMENT_TOKENS = {
    "cache", "caches", "temp", "tmp", "log", "logs", "crashdump", "crashdumps",
    "minidump", "minidumps", "shadercache", "dxcache", "glcache", "codestore",
    "aha", "gpucache", "codecache",
}


def _extract_path_segment_tokens(raw_path: str) -> tuple[set[str], list[str]]:
    segments = [seg.strip().lower() for seg in str(raw_path).replace("/", "\\").split("\\") if seg.strip() and not seg.endswith(":")]
    tokens: set[str] = set()
    for seg in segments:
        tokens.add(seg)
        for tok in re.split(r"[^a-z0-9\u4e00-\u9fff]+", seg):
            if tok:
                tokens.add(tok)
    return tokens, segments


def _analyze_offline(summary: dict[str, Any]) -> dict[str, Any]:
    """Deterministic local rule + structure heuristic recognizer."""
    path_low = str(summary["path"]).lower()
    markers = set(summary.get("markers", []))
    exts = {e["ext"]: e for e in summary.get("top_extensions", [])}
    seg_tokens, raw_segments = _extract_path_segment_tokens(path_low)

    if summary.get("is_reparse"):
        return {
            "what_is_it": "这是已完成无损迁移的 NTFS 联接点（软链接快捷入口），真实文件已在目标大盘上。",
            "safety_verdict": "keep_protected",
            "risk_label": "已受保护联接",
            "advice": "切勿直接删除该入口，否则对应软件会打不开。",
            "can_clean_suggestion": False,
            "can_migrate_suggestion": False,
        }

    if not summary.get("safety_recycle_allowed"):
        can_mig = bool(summary.get("safety_migrate_allowed")) and bool(summary.get("is_dir"))
        return {
            "what_is_it": f"系统或受保护的核心用户目录（{summary['name']}）。",
            "safety_verdict": "keep_protected",
            "risk_label": "受保护不可直接清",
            "advice": f"{summary.get('safety_recycle_reason')}。" + ("如果是大软件数据目录可考虑搬家。" if can_mig else ""),
            "can_clean_suggestion": False,
            "can_migrate_suggestion": can_mig,
        }

    if ".git" in markers or "package.json" in markers or "pyproject.toml" in markers or "cargo.toml" in markers:
        return {
            "what_is_it": "软件工程或代码仓库目录（检测到 .git 或项目清单文件）。",
            "safety_verdict": "keep_protected",
            "risk_label": "代码/工程目录",
            "advice": "含代码工程或版本历史，切勿整体当作垃圾清理；若体积过大仅清理里面的 node_modules / .venv 缓存或整体迁去 E 盘。",
            "can_clean_suggestion": False,
            "can_migrate_suggestion": bool(summary.get("safety_migrate_allowed")),
        }

    # Always prioritize document/contract/project protection BEFORE any cache heuristics!
    has_protected_docs = any(ext in _PROTECTED_DOC_EXTS for ext in exts)
    has_protected_dir_name = bool(_PROTECTED_DOC_TOKENS & seg_tokens)
    if has_protected_docs or has_protected_dir_name:
        doc_ext_preview = ", ".join([e for e in exts if e in _PROTECTED_DOC_EXTS][:4]) or "文档/业务目录"
        return {
            "what_is_it": f"检测到文档、合同或业务资料特征（{doc_ext_preview}），即使同目录混有少量 .log/.tmp 也不属于纯缓存。",
            "safety_verdict": "review_carefully",
            "risk_label": "含个人/办公文档",
            "advice": "检测到 Office 文档、PDF、配置文件或资料目录名称，切勿一键当成缓存删除；如需整理请先点「打开位置」人工核对，或单独挑出 .tmp/.log 清理。",
            "can_clean_suggestion": False,
            "can_migrate_suggestion": bool(summary.get("safety_migrate_allowed")) and bool(summary.get("is_dir")),
        }

    # Strict path segment token match (never substring like "log" matching "Catalog")
    has_cache_token = bool(_CACHE_SEGMENT_TOKENS & seg_tokens) or any(
        seg == "service worker" or seg.endswith(".new") for seg in raw_segments
    )
    has_cache_ext = any(e in exts for e in (".tmp", ".dmp", ".log"))
    # Avoid classifying arbitrary multi-ext non-cache folders solely due to a stray .log unless cache-focused
    if has_cache_token or has_cache_ext:
        return {
            "what_is_it": f"从目录结构特征及扩展名（{', '.join(list(exts.keys())[:4]) or '缓存文件'}）看，属于软件/系统生成的临时文件或可再生缓存。",
            "safety_verdict": "safe_cache",
            "risk_label": "疑似可再生缓存",
            "advice": "先闭对应软件后可移入回收站尝试释放；若遇到报错或程序重启再从回收站还原即可。",
            "can_clean_suggestion": True,
            "can_migrate_suggestion": False,
        }

    model_exts = {".gguf", ".safetensors", ".bin", ".pt", ".ckpt", ".onnx", ".vhdx", ".iso"}
    if any(e in exts for e in model_exts) or bool({"ollama", "huggingface", "model", "models", "docker", "wsl", "vmware"} & seg_tokens):
        return {
            "what_is_it": "大体积模型权重、虚拟磁盘镜像或离线镜像包（含 .gguf/.safetensors/.vhdx/.iso 等特征文件）。",
            "safety_verdict": "recommend_migrate",
            "risk_label": "大模型/镜像大户",
            "advice": "删除需重新耗时下载；如果在 C 盘强烈建议用「环境变量改盘」或「C 盘无损搬家」移到 E/F 盘。",
            "can_clean_suggestion": False,
            "can_migrate_suggestion": bool(summary.get("safety_migrate_allowed")),
        }

    chat_tokens = {"tencent", "wechat", "xwechat", "qq", "lark", "larkshell", "dingtalk", "jianying", "jianyingpro", "ugreen", "nas"}
    if bool(chat_tokens & seg_tokens) or "msg" in markers or "filestorage" in markers:
        return {
            "what_is_it": "桌面通讯、影音剪辑或网盘客户端（如微信/QQ/飞书/剪映/绿联云）本地目录。",
            "safety_verdict": "recommend_migrate",
            "risk_label": "常用软件核心数据",
            "advice": "可能包含聊天图片、草稿工程或同步索引，切勿整目录直接删除；推荐在软件内清缓存或搬家去 E/F 盘。",
            "can_clean_suggestion": False,
            "can_migrate_suggestion": bool(summary.get("safety_migrate_allowed")),
        }

    if ".exe" in exts or ".msi" in exts:
        return {
            "what_is_it": "安装程序包或软件运行程序目录（检测到 .exe / .msi）。",
            "safety_verdict": "review_carefully",
            "risk_label": "安装包或程序目录",
            "advice": "如果位于 Downloads/缓存目录且软件已装好，旧安装包可清；如果位于安装目录，请勿直接删，可考虑无损搬家。",
            "can_clean_suggestion": False,
            "can_migrate_suggestion": bool(summary.get("safety_migrate_allowed")),
        }

    return {
        "what_is_it": f"位于 {Path(summary['path']).parent} 下的常规目录「{summary['name']}」（采样 {summary['sampled_files']} 个文件，主要后缀：{', '.join(list(exts.keys())[:4]) or '未知'}）。",
        "safety_verdict": "review_carefully",
        "risk_label": "建议核对后决定",
        "advice": "离线特征库暂无该软件专属条目，建议点「打开位置」确认用途，或添加你的 AI API 进行深度语义识别。",
        "can_clean_suggestion": False,
        "can_migrate_suggestion": bool(summary.get("safety_migrate_allowed")),
    }


def _http_post_json(url: str, payload: dict[str, Any], headers: dict[str, str], timeout_sec: float) -> dict[str, Any]:
    body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    req = urllib.request.Request(
        url,
        data=body,
        headers={"Content-Type": "application/json", "Accept": "application/json", **headers},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout_sec) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            return json.loads(raw)
    except urllib.error.HTTPError as exc:
        err_body = exc.read().decode("utf-8", errors="replace")[:400]
        raise RuntimeError(f"AI API 返回 HTTP {exc.code}: {err_body}") from exc
    except urllib.error.URLError as exc:
        raise RuntimeError(f"无法连接 AI API ({url}): {exc.reason}") from exc


def _call_ai_provider(
    profile: dict[str, Any],
    system_prompt: str,
    user_prompt: str,
    *,
    timeout_sec: float = 25.0,
) -> str:
    provider = str(profile.get("provider", "offline")).strip().lower()
    base_url = str(profile.get("base_url", "")).strip().rstrip("/")
    model = str(profile.get("model", "")).strip()
    api_key = str(profile.get("api_key", "")).strip()

    if provider in _OPENAI_COMPAT_PROVIDERS:
        if not base_url:
            raise ValueError("请填写 AI API Base URL")
        if not api_key:
            raise ValueError("请填写 AI API Key")
        endpoint = base_url if base_url.endswith("/chat/completions") else f"{base_url}/chat/completions"
        data = _http_post_json(
            endpoint,
            {
                "model": model or "gpt-4o-mini",
                "messages": [
                    {"role": "system", "content": system_prompt},
                    {"role": "user", "content": user_prompt},
                ],
                "temperature": 0.2,
            },
            {"Authorization": f"Bearer {api_key}"},
            timeout_sec,
        )
        choices = data.get("choices") or []
        if not choices:
            raise RuntimeError(f"AI API 未返回 choices: {data}")
        return str(choices[0].get("message", {}).get("content", "")).strip()

    if provider == "ollama":
        base = base_url or "http://127.0.0.1:11434"
        endpoint = base if base.endswith("/api/chat") else f"{base}/api/chat"
        data = _http_post_json(
            endpoint,
            {
                "model": model or "qwen2.5:7b",
                "messages": [
                    {"role": "system", "content": system_prompt},
                    {"role": "user", "content": user_prompt},
                ],
                "stream": False,
            },
            {},
            timeout_sec,
        )
        return str(data.get("message", {}).get("content", "")).strip()

    if provider == "gemini":
        if not api_key:
            raise ValueError("请填写 Google Gemini API Key")
        base = base_url or "https://generativelanguage.googleapis.com/v1beta"
        mdl = model or "gemini-2.5-flash"
        endpoint = f"{base}/models/{urllib.parse.quote(mdl)}:generateContent?key={urllib.parse.quote(api_key)}"
        data = _http_post_json(
            endpoint,
            {
                "system_instruction": {"parts": [{"text": system_prompt}]},
                "contents": [{"role": "user", "parts": [{"text": user_prompt}]}],
                "generationConfig": {"temperature": 0.2},
            },
            {},
            timeout_sec,
        )
        cands = data.get("candidates") or []
        if not cands:
            raise RuntimeError(f"Gemini 未返回内容: {data}")
        parts = cands[0].get("content", {}).get("parts") or []
        return "".join(str(p.get("text", "")) for p in parts).strip()

    if provider == "anthropic":
        if not api_key:
            raise ValueError("请填写 Anthropic API Key")
        base = base_url or "https://api.anthropic.com/v1"
        endpoint = base if base.endswith("/messages") else f"{base}/messages"
        data = _http_post_json(
            endpoint,
            {
                "model": model or "claude-3-5-haiku-latest",
                "max_tokens": 700,
                "system": system_prompt,
                "messages": [{"role": "user", "content": user_prompt}],
            },
            {"x-api-key": api_key, "anthropic-version": "2023-06-01"},
            timeout_sec,
        )
        blocks = data.get("content") or []
        return "".join(str(b.get("text", "")) for b in blocks if b.get("type") == "text").strip()

    raise ValueError(f"不支持的 AI 提供商: {provider}")


def _extract_json_object(raw_text: str) -> dict[str, Any] | None:
    cleaned = raw_text.strip()
    m = re.search(r"\{.*\}", cleaned, flags=re.S)
    if not m:
        return None
    try:
        obj = json.loads(m.group(0))
        return obj if isinstance(obj, dict) else None
    except json.JSONDecodeError:
        return None


def test_ai_connection(profile: dict[str, Any], *, timeout_sec: float = 12.0) -> dict[str, Any]:
    """Ping a configured AI profile (or Ollama tags / offline mode)."""
    provider = str(profile.get("provider", "offline")).strip().lower()
    started = time.perf_counter()
    if provider == "offline":
        return {"ok": True, "provider": "offline", "latency_ms": 0.1, "reply": "内置离线特征识别随时就绪"}

    try:
        if provider == "ollama":
            base = str(profile.get("base_url") or "http://127.0.0.1:11434").strip().rstrip("/")
            with urllib.request.urlopen(f"{base}/api/tags", timeout=min(5.0, timeout_sec)) as r:
                tags = json.loads(r.read().decode("utf-8", errors="replace"))
                models = [m.get("name") for m in tags.get("models", [])]
            return {
                "ok": True,
                "provider": "ollama",
                "latency_ms": round((time.perf_counter() - started) * 1000, 1),
                "models": models,
                "reply": f"Ollama 已连接，可用模型: {', '.join(models[:6]) or '未检测到已拉取模型'}",
            }
        reply = _call_ai_provider(
            profile,
            "You are a concise disk cleanup assistant.",
            "Reply with only the word READY.",
            timeout_sec=timeout_sec,
        )
        return {
            "ok": True,
            "provider": provider,
            "latency_ms": round((time.perf_counter() - started) * 1000, 1),
            "reply": reply[:120],
        }
    except Exception as exc:
        return {
            "ok": False,
            "provider": provider,
            "latency_ms": round((time.perf_counter() - started) * 1000, 1),
            "error": str(exc),
        }


def analyze_path_with_ai(
    raw_path: str,
    switchboard: Switchboard,
    ai_cfg: dict[str, Any],
    *,
    question: str | None = None,
    profile_id: str | None = None,
    secret_store: SecretStore | None = None,
) -> dict[str, Any]:
    """Identify a Windows folder/file and safety advice using built-in offline engine or user's API."""
    if not ai_cfg.get("enabled", True):
        raise RuntimeError("内置 AI 识别开关已关闭，请在「偏好与高级开关」中开启。")

    include_filenames = bool(ai_cfg.get("send_filenames", True))
    summary = collect_path_profile(
        raw_path,
        switchboard,
        include_filenames=include_filenames,
    )
    offline = _analyze_offline(summary)
    profile = resolve_active_profile(ai_cfg, profile_id=profile_id, secret_store=secret_store)
    provider = str(profile.get("provider", "offline")).strip().lower()
    timeout_sec = float(ai_cfg.get("timeout_sec", 25.0))

    if provider == "offline":
        return {
            **offline,
            "path": summary["path"],
            "mode": "offline",
            "provider_name": profile.get("name", "内置离线特征识别"),
            "model": profile.get("model", "builtin-heuristic-v1"),
            "redacted_for_outbound": not include_filenames,
            "evidence": summary,
        }

    drive_part, _ = os.path.splitdrive(str(summary["path"]))
    outbound_path = (
        summary["path"]
        if include_filenames
        else f"{drive_part or 'DISK:'}\\[已隐藏本地路径:{'目录' if summary['is_dir'] else '文件'}]"
    )
    outbound_markers = summary["markers"] if include_filenames else []
    outbound_children = (
        summary["top_children"]
        if include_filenames
        else [
            {"name": f"item_{idx + 1}", "is_dir": c.get("is_dir"), "is_reparse": c.get("is_reparse"), "size_bytes": c.get("size_bytes")}
            for idx, c in enumerate(summary["top_children"])
        ]
    )

    sys_prompt = (
        "你是 Windows 存储空间整理与系统安全顾问。用户正在整理硬盘（重点是给 C 盘减负，尽量保留个人数据、聊天记录和软件可用性）。\n"
        "严格根据提供的目录路径与结构摘要（不猜测没提供的文件内容），仅返回一段合法 JSON，字段如下：\n"
        '{"what_is_it":"通俗易懂说明这是什么软件/数据的目录（1-2句）",'
        '"safety_verdict":"safe_cache|review_carefully|recommend_migrate|keep_protected",'
        '"risk_label":"简短4-8字标签",'
        '"advice":"具体可操作的中文建议（能否放入回收站/是否会丢聊天记录或配置/是否推荐无损搬家到 E 盘）",'
        '"can_clean_suggestion":true/false,'
        '"can_migrate_suggestion":true/false}'
    )
    payload = {
        "path": outbound_path,
        "is_dir": summary["is_dir"],
        "is_reparse_point": summary["is_reparse"],
        "sampled_bytes": summary["sampled_bytes"],
        "sampled_files": summary["sampled_files"],
        "top_extensions": summary["top_extensions"],
        "top_children": outbound_children,
        "markers": outbound_markers,
        "guardrail_recycle_allowed": summary["safety_recycle_allowed"],
        "user_question": question or "请判断这是什么文件或文件夹，能不能安全清理或搬家？",
    }
    raw_reply = _call_ai_provider(
        profile,
        sys_prompt,
        json.dumps(payload, ensure_ascii=False),
        timeout_sec=timeout_sec,
    )
    parsed = _extract_json_object(raw_reply)
    if parsed:
        verdict = str(parsed.get("safety_verdict", offline["safety_verdict"]))
        can_clean = bool(parsed.get("can_clean_suggestion", False)) and bool(summary["safety_recycle_allowed"]) and not summary["is_reparse"]
        can_mig = bool(parsed.get("can_migrate_suggestion", False)) and bool(summary["safety_migrate_allowed"]) and bool(summary["is_dir"])
        if not summary["safety_recycle_allowed"]:
            verdict = "keep_protected"
            can_clean = False
        return {
            "path": summary["path"],
            "mode": "api",
            "provider_name": profile.get("name", provider),
            "model": profile.get("model", ""),
            "what_is_it": str(parsed.get("what_is_it") or raw_reply[:300]),
            "safety_verdict": verdict,
            "risk_label": str(parsed.get("risk_label") or offline["risk_label"]),
            "advice": str(parsed.get("advice") or offline["advice"]),
            "can_clean_suggestion": can_clean,
            "can_migrate_suggestion": can_mig,
            "evidence": summary,
        }

    # Plain-text response fallback if LLM did not adhere to JSON output
    return {
        "path": summary["path"],
        "mode": "api",
        "provider_name": profile.get("name", provider),
        "model": profile.get("model", ""),
        "what_is_it": raw_reply,
        "safety_verdict": offline["safety_verdict"],
        "risk_label": offline["risk_label"],
        "advice": offline["advice"],
        "can_clean_suggestion": False,
        "can_migrate_suggestion": bool(summary["safety_migrate_allowed"]) and bool(summary["is_dir"]),
        "evidence": summary,
    }


def ask_disk_advisor(
    question: str,
    context_summary: dict[str, Any],
    ai_cfg: dict[str, Any],
    *,
    profile_id: str | None = None,
    secret_store: SecretStore | None = None,
) -> dict[str, Any]:
    """Answer free-form disk cleanup questions grounded on the user's current drive/scan state."""
    if not ai_cfg.get("enabled", True):
        raise RuntimeError("内置 AI 识别开关已关闭，请在「偏好与高级开关」中开启。")
    q = question.strip()
    if not q:
        raise ValueError("请输入想咨询的问题")

    profile = resolve_active_profile(ai_cfg, profile_id=profile_id, secret_store=secret_store)
    provider = str(profile.get("provider", "offline")).strip().lower()
    timeout_sec = float(ai_cfg.get("timeout_sec", 25.0))

    if provider == "offline":
        drives = context_summary.get("drives", [])
        low_drives = [d["drive"] for d in drives if d.get("low_space_warning")]
        rec = round(float(context_summary.get("cached_reclaimable_gb", 0)), 2)
        rb_mb = round(float(context_summary.get("recycle_bin_bytes", 0)) / (1024 * 1024), 1)
        lines = [
            f"当前使用的是【内置离线规则顾问】（配置你的 DeepSeek / 通义 / Gemini / Ollama API 后可做更灵活问答）：",
            f"1. 硬盘空间现状：{', '.join(f'{d['drive']}剩{d['free_gb']}GB' for d in drives) or '请先刷新概览'}；紧张盘：{', '.join(low_drives) or '暂无'}。",
            f"2. 清理建议：到「智能瘦身」优先清理「放心清 (L1)」缓存" + (f"（已扫描出约 {rec} GB）" if rec > 0 else "") + (f"；回收站当前暂存 {rb_mb} MB。" if rb_mb > 0 else "。"),
            "3. 搬家建议：到「C 盘无损搬家」把微信/QQ、飞书、剪映或 Ollama 模型迁往空间充裕的 E/F 盘（保留备份确认正常后再清理备份）。",
        ]
        return {
            "mode": "offline",
            "provider_name": profile.get("name", "内置离线特征识别"),
            "model": profile.get("model", "builtin-heuristic-v1"),
            "answer": "\n".join(lines),
        }

    sys_prompt = (
        "你是本机 TidyDrive（磁盘轻收纳）内的智能顾问。请根据提供的本机硬盘容量、常见缓存扫描概览、回收站及迁移状态摘要，"
        "用简洁直观的大白话中文回答用户的问题，优先保证微信聊天记录、个人文档和已装软件的安全，给出清晰的前三步操作建议。"
    )
    user_prompt = f"用户问题：{q}\n\n本机状态摘要：\n{json.dumps(context_summary, ensure_ascii=False)}"
    answer = _call_ai_provider(profile, sys_prompt, user_prompt, timeout_sec=timeout_sec)
    return {
        "mode": "api",
        "provider_name": profile.get("name", provider),
        "model": profile.get("model", ""),
        "answer": answer,
    }
