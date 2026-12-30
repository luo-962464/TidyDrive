(() => {
  const root = document.documentElement;
  const themeBtns = document.querySelectorAll('[data-set-theme]');
  const themedImgs = document.querySelectorAll('img[data-light][data-dark]');
  const lightbox = document.getElementById('lightbox');
  const lightboxImg = document.getElementById('lightbox-img');
  const lightboxClose = document.getElementById('lightbox-close');
  const videoModal = document.getElementById('video-modal');
  const videoClose = document.getElementById('video-close');
  const demoVideo = document.getElementById('demo-video');
  const videoError = document.getElementById('video-error');
  const videoFallbackLink = document.getElementById('video-fallback-link');
  const toastEl = document.getElementById('toast');
  let toastTimer = null;
  let lastTriggerEl = null;

  const lockScroll = () => document.body.classList.add('modal-open');
  const unlockScroll = () => {
    const anyOpen = (lightbox && !lightbox.hidden) || (videoModal && !videoModal.hidden);
    if (!anyOpen) document.body.classList.remove('modal-open');
  };
  const restoreFocus = () => {
    if (lastTriggerEl && typeof lastTriggerEl.focus === 'function') {
      try { lastTriggerEl.focus(); } catch {}
      lastTriggerEl = null;
    }
  };
  const trapModalTab = (modalEl, e) => {
    if (!modalEl || modalEl.hidden || e.key !== 'Tab') return;
    const focusables = [...modalEl.querySelectorAll('a[href], button:not([disabled]), video[controls], [tabindex]:not([tabindex="-1"])')]
      .filter((el) => el.offsetParent !== null);
    if (focusables.length === 0) return;
    const first = focusables[0];
    const last = focusables[focusables.length - 1];
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  };

  function showToast(msg) {
    toastEl.textContent = msg;
    toastEl.classList.add('show');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.remove('show'), 2200);
  }

  async function copyText(text, successMsg) {
    try {
      if (navigator.clipboard && window.isSecureContext) {
        await navigator.clipboard.writeText(text);
      } else {
        const ta = document.createElement('textarea');
        ta.value = text;
        ta.style.position = 'fixed';
        ta.style.opacity = '0';
        document.body.appendChild(ta);
        ta.select();
        document.execCommand('copy');
        ta.remove();
      }
      showToast(successMsg || '已复制');
      return true;
    } catch {
      showToast('复制失败，请手动选中复制');
      return false;
    }
  }

  function applyTheme(theme, persist = false) {
    const mode = theme === 'dark' ? 'dark' : 'light';
    root.setAttribute('data-theme', mode);
    themeBtns.forEach((btn) => {
      btn.setAttribute('aria-pressed', String(btn.dataset.setTheme === mode));
    });
    themedImgs.forEach((img) => {
      const target = mode === 'dark' ? img.dataset.dark : img.dataset.light;
      if (target && img.getAttribute('src') !== target) {
        img.setAttribute('src', target);
      }
      if (img.id === 'hero-shot') {
        img.setAttribute('alt', mode === 'dark' ? 'TidyDrive 深色模式实机主界面' : 'TidyDrive 浅色模式实机主界面');
      }
    });
    if (persist) {
      try { localStorage.setItem('tidydrive_theme', mode); } catch {}
    }
  }

  const savedTheme = (() => {
    try { return localStorage.getItem('tidydrive_theme'); } catch { return null; }
  })();
  // Default to clean crisp light mode unless the user explicitly toggled or prefers dark
  const initialTheme = savedTheme || (window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light');
  applyTheme(initialTheme, false);

  themeBtns.forEach((btn) => {
    btn.addEventListener('click', () => applyTheme(btn.dataset.setTheme, true));
  });

  // Click any real app screenshot to zoom (with scroll lock & focus restore)
  const closeLightbox = () => {
    if (!lightbox || lightbox.hidden) return;
    lightbox.hidden = true;
    unlockScroll();
    restoreFocus();
  };
  document.querySelectorAll('.app-window img, .feature-media img').forEach((img) => {
    img.setAttribute('tabindex', '0');
    img.setAttribute('role', 'button');
    const open = () => {
      if (!lightbox || !lightboxImg) return;
      lastTriggerEl = document.activeElement;
      lightboxImg.src = img.currentSrc || img.src;
      lightboxImg.alt = img.alt;
      lightbox.hidden = false;
      lockScroll();
      if (lightboxClose) lightboxClose.focus();
    };
    img.addEventListener('click', open);
    img.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        open();
      }
    });
  });
  if (lightbox) {
    lightbox.addEventListener('click', (e) => {
      if (e.target === lightbox || e.target === lightboxClose) closeLightbox();
    });
  }
  document.addEventListener('keydown', (e) => {
    if (lightbox && !lightbox.hidden) {
      if (e.key === 'Escape') closeLightbox();
      else trapModalTab(lightbox, e);
    }
  });

  // WeChat/QQ & Mobile hints
  const ua = navigator.userAgent || '';
  const qp = new URLSearchParams(window.location.search);
  const isWeChatOrQQ = /MicroMessenger|MQQBrowser|\bQQ\//i.test(ua) || qp.get('preview') === 'wechat';
  const isMobile = /Android|iPhone|iPad|iPod|HarmonyOS/i.test(ua) || qp.get('preview') === 'mobile';
  const wechatBanner = document.getElementById('wechat-banner');
  const mobileBanner = document.getElementById('mobile-banner');
  if (isWeChatOrQQ && wechatBanner) wechatBanner.hidden = false;
  else if (isMobile && mobileBanner) mobileBanner.hidden = false;

  document.querySelectorAll('[data-copy-page]').forEach((btn) => {
    btn.addEventListener('click', () => copyText(window.location.href, '已复制链接，请在电脑浏览器打开'));
  });

  const flashCopiedButton = (btn) => {
    if (!btn || !btn.classList.contains('copy-btn')) return;
    if (!btn.dataset.origLabel) btn.dataset.origLabel = btn.textContent;
    btn.textContent = '✓ 已复制';
    btn.classList.add('copied');
    clearTimeout(btn._copyTimer);
    btn._copyTimer = setTimeout(() => {
      btn.textContent = btn.dataset.origLabel;
      btn.classList.remove('copied');
    }, 1600);
  };

  document.querySelectorAll('[data-copy-target]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const target = document.getElementById(btn.dataset.copyTarget);
      if (target) {
        copyText(target.textContent.trim(), btn.dataset.copyMsg || '已复制').then((ok) => {
          if (ok) flashCopiedButton(btn);
        });
      }
    });
  });

  const appendSafeLink = (parent, href, text) => {
    if (!href || !/^https?:\/\//i.test(href)) return false;
    const a = document.createElement('a');
    a.href = href;
    a.target = '_blank';
    a.rel = 'noopener';
    a.textContent = text;
    parent.appendChild(a);
    return true;
  };

  function applyRelease(data) {
    if (!data || typeof data !== 'object') return;
    const ver = data.version ? `v${String(data.version).replace(/^v/, '')}` : '';
    const size = data.fileSizeLabel || '';
    const bytes = Number.isFinite(data.fileSizeBytes) ? data.fileSizeBytes.toLocaleString('en-US') : '';
    const date = data.releasedAt || '';
    const dl = data.downloads || {};
    const site = data.site || {};

    const setText = (id, val) => {
      const el = document.getElementById(id);
      if (el && val) el.textContent = val;
    };
    const setHref = (id, val) => {
      const el = document.getElementById(id);
      if (el && val && /^https?:\/\//i.test(val)) el.setAttribute('href', val);
    };

    if (ver && date) setText('hero-badge', `${ver} · ${date} · MIT 开源免费`);
    if (ver) {
      setText('spec-version', ver);
      setText('tbl-version', date ? `${ver}（发布于 ${date}）` : ver);
    }
    if (size) {
      setText('spec-size', size);
      setText('tbl-size', bytes ? `${size}（${bytes} 字节）` : size);
    }
    if (data.fileName) setText('tbl-file', data.fileName);
    if (data.systemReq) setText('tbl-sys', `${data.systemReq}，零运行库依赖`);
    if (data.fileName && size && data.systemReq) {
      setText('meta-line', `${data.fileName} · ${size} · ${data.systemReq} · 免安装`);
    }

    const useCn = dl.cnMirror && /^https?:\/\//i.test(dl.cnMirror);
    const primaryUrl = useCn ? dl.cnMirror : dl.githubRelease;
    if (primaryUrl && /^https?:\/\//i.test(primaryUrl)) {
      ['primary-download', 'nav-download', 'dl-primary-btn'].forEach((id) => setHref(id, primaryUrl));
    }

    if (useCn) {
      setText('primary-download-label', dl.cnMirrorLabel || '国内高速下载 Windows 版');
      setText('dl-primary-label', dl.cnMirrorLabel || '国内高速下载');
      setText('dl-source-desc', '主按钮直连国内 CNB 镜像；若异常可改用下方 GitHub 备用直链。');
      const meta = document.getElementById('hero-meta');
      if (meta) {
        meta.textContent = '';
        const span = document.createElement('span');
        span.textContent = `${data.fileName || 'TidyDrive-Glass-win64.exe'} · ${size || '5.20 MB'} · 免安装`;
        meta.appendChild(span);
        appendSafeLink(meta, dl.githubRelease, 'GitHub 备链');
        if (dl.backupPan) appendSafeLink(meta, dl.backupPan, '网盘备用');
        appendSafeLink(meta, dl.githubReleasePage, '全部版本');
      }
      setHref('dl-alt-btn', dl.githubRelease);
      setText('dl-alt-btn', 'GitHub 备链');
    } else {
      setHref('dl-alt-btn', dl.githubReleasePage);
    }

    if (dl.demoVideo && demoVideo && (/^https?:\/\//i.test(dl.demoVideo) || /^\.\//.test(dl.demoVideo))) {
      demoVideo.dataset.src = dl.demoVideo;
      if (videoFallbackLink) videoFallbackLink.setAttribute('href', dl.demoVideo);
    }
    setHref('releases-link', dl.githubReleasePage);
    setHref('repo-link', dl.repoUrl);
    setHref('nav-repo', dl.repoUrl);
    setHref('band-star-link', dl.repoUrl);
    setHref('nudge-star-link', dl.repoUrl);
    setHref('footer-repo', dl.repoUrl);
    setHref('footer-security', dl.securityUrl);
    setHref('checksum-link', dl.checksumUrl);
    setHref('home-link', site.homeUrl);
    setText('home-link', site.homeLabel);

    if (data.sha256) setText('sha256-value', data.sha256);
    if (data.sha256Note) setText('sha256-note', data.sha256Note);

    const clList = document.getElementById('changelog-list');
    if (clList && Array.isArray(data.changelog) && data.changelog.length > 0) {
      clList.textContent = '';
      data.changelog.forEach((item) => {
        const li = document.createElement('li');
        li.textContent = item;
        clList.appendChild(li);
      });
    }

    const icpRow = document.getElementById('icp-row');
    if (icpRow) {
      icpRow.textContent = '';
      let hasItem = false;
      if (site.icpNumber) {
        appendSafeLink(icpRow, 'https://beian.miit.gov.cn/', site.icpNumber);
        hasItem = true;
      } else if (site.icpStatusText) {
        const span = document.createElement('span');
        span.textContent = site.icpStatusText;
        icpRow.appendChild(span);
        hasItem = true;
      }
      if (site.mpsNumber && site.mpsCode) {
        if (hasItem) {
          const sep = document.createElement('span');
          sep.textContent = '·';
          icpRow.appendChild(sep);
        }
        appendSafeLink(
          icpRow,
          `https://beian.mps.gov.cn/#/query/webSearch?code=${encodeURIComponent(site.mpsCode)}`,
          site.mpsNumber
        );
      }
    }
  }

  // Lazy-loaded 42s Demo Video Modal + chapter jumps + error fallback + focus restore
  const closeVideoModal = () => {
    if (!videoModal || videoModal.hidden) return;
    videoModal.hidden = true;
    if (demoVideo) demoVideo.pause();
    unlockScroll();
    restoreFocus();
  };
  const openVideoAt = (sec, trigger) => {
    if (!videoModal || !demoVideo) return;
    lastTriggerEl = trigger || document.activeElement;
    if (videoError) videoError.hidden = true;
    const src = demoVideo.dataset.src || './assets/demo-v2.3.mp4';
    if (videoFallbackLink) videoFallbackLink.setAttribute('href', src);
    if (!demoVideo.getAttribute('src')) {
      demoVideo.setAttribute('src', src);
    }
    videoModal.hidden = false;
    lockScroll();
    if (videoClose) videoClose.focus();
    const seekAndPlay = () => {
      try {
        if (Number.isFinite(sec) && sec >= 0) demoVideo.currentTime = sec;
      } catch {}
      demoVideo.play().catch(() => {});
    };
    if (demoVideo.readyState >= 1) {
      seekAndPlay();
    } else {
      demoVideo.addEventListener('loadedmetadata', seekAndPlay, { once: true });
      demoVideo.load();
    }
  };
  if (demoVideo && videoError) {
    demoVideo.addEventListener('error', () => { videoError.hidden = false; });
  }
  const chapterChips = [...document.querySelectorAll('.chapter-chip[data-open-video]')];
  if (demoVideo && chapterChips.length) {
    demoVideo.addEventListener('timeupdate', () => {
      const t = demoVideo.currentTime || 0;
      let activeIdx = -1;
      chapterChips.forEach((chip, i) => {
        if (t >= Number(chip.dataset.openVideo || 0)) activeIdx = i;
      });
      chapterChips.forEach((chip, i) => chip.classList.toggle('active', i === activeIdx));
    });
  }
  document.querySelectorAll('[data-open-video]').forEach((btn) => {
    btn.addEventListener('click', () => openVideoAt(Number(btn.dataset.openVideo || 0), btn));
  });
  videoClose?.addEventListener('click', closeVideoModal);
  videoModal?.addEventListener('click', (e) => {
    if (e.target === videoModal) closeVideoModal();
  });
  document.addEventListener('keydown', (e) => {
    if (videoModal && !videoModal.hidden) {
      if (e.key === 'Escape') closeVideoModal();
      else trapModalTab(videoModal, e);
    }
  });

  // Navbar active section scrollspy
  const navLinks = [...document.querySelectorAll('.nav-links a[href^="#"]')];
  if ('IntersectionObserver' in window && navLinks.length) {
    const map = new Map(navLinks.map((a) => [a.getAttribute('href').slice(1), a]));
    const io = new IntersectionObserver((entries) => {
      entries.forEach((entry) => {
        if (entry.isIntersecting) {
          navLinks.forEach((a) => a.classList.remove('active'));
          const hit = map.get(entry.target.id);
          if (hit) hit.classList.add('active');
        }
      });
    }, { rootMargin: '-25% 0px -60% 0px', threshold: 0 });
    map.forEach((_, id) => {
      const el = document.getElementById(id);
      if (el) io.observe(el);
    });
  }

  // Non-blocking post-download GitHub Star nudge (at most once per session once dismissed)
  const starNudge = document.getElementById('star-nudge');
  const NUDGE_KEY = 'tidydrive_star_nudge_seen';
  const markNudgeSeen = () => {
    try { sessionStorage.setItem(NUDGE_KEY, '1'); } catch {}
  };
  const closeNudge = () => {
    if (starNudge) starNudge.hidden = true;
    markNudgeSeen();
  };
  document.getElementById('star-nudge-close')?.addEventListener('click', closeNudge);
  document.getElementById('star-nudge-later')?.addEventListener('click', closeNudge);
  document.getElementById('nudge-star-link')?.addEventListener('click', closeNudge);
  ['primary-download', 'nav-download', 'dl-primary-btn'].forEach((id) => {
    document.getElementById(id)?.addEventListener('click', () => {
      let seen = false;
      try { seen = sessionStorage.getItem(NUDGE_KEY) === '1'; } catch {}
      if (!seen && starNudge) starNudge.hidden = false;
    });
  });

  // Optional live GitHub star count with 30-min localStorage cache (3s timeout, silent fail in China)
  const renderStarCount = (count) => {
    if (typeof count === 'number' && count > 0) {
      document.querySelectorAll('[data-star-count]').forEach((el) => {
        el.textContent = count.toLocaleString('en-US');
        el.hidden = false;
      });
    }
  };
  if (window.location.protocol !== 'file:') {
    const STAR_CACHE_KEY = 'tidydrive_star_cache';
    const CACHE_TTL = 30 * 60 * 1000;
    let cached = null;
    try {
      const raw = localStorage.getItem(STAR_CACHE_KEY);
      if (raw) {
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed.count === 'number' && Date.now() - parsed.ts < CACHE_TTL) {
          cached = parsed.count;
        }
      }
    } catch {}

    if (cached !== null) {
      renderStarCount(cached);
    } else {
      const ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
      const timer = ctrl ? setTimeout(() => ctrl.abort(), 3000) : null;
      fetch('https://api.github.com/repos/luo-962464/TidyDrive', ctrl ? { signal: ctrl.signal } : {})
        .then((res) => (res.ok ? res.json() : null))
        .then((repo) => {
          if (repo && typeof repo.stargazers_count === 'number') {
            try {
              localStorage.setItem(STAR_CACHE_KEY, JSON.stringify({ count: repo.stargazers_count, ts: Date.now() }));
            } catch {}
            renderStarCount(repo.stargazers_count);
          }
        })
        .catch(() => {})
        .finally(() => { if (timer) clearTimeout(timer); });
    }
  }

  if (window.location.protocol !== 'file:') {
    fetch('./latest.json', { cache: 'no-cache' })
      .then((res) => (res.ok ? res.json() : null))
      .then(applyRelease)
      .catch(() => {});
  }
})();
