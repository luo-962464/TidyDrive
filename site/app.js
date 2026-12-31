(() => {
  const root = document.documentElement;
  const themeBtns = document.querySelectorAll('[data-set-theme]');
  const themedImgs = document.querySelectorAll('img[data-light][data-dark]:not(#hero-shot)');
  const compareWindow = document.getElementById('compare-window');
  const compareRange = document.getElementById('compare-range');
  const compareReset = document.getElementById('compare-reset');
  const compareZoom = document.getElementById('compare-zoom');
  const heroShot = document.getElementById('hero-shot');
  const setSplit = (pct, smooth = false) => {
    if (!compareWindow) return;
    const clamped = Math.max(0, Math.min(100, pct));
    if (smooth) compareWindow.classList.add('is-smooth');
    else compareWindow.classList.remove('is-smooth');
    compareWindow.style.setProperty('--split', `${clamped}%`);
    if (compareRange) compareRange.value = String(clamped);
    const lb = document.querySelector('.compare-label.light');
    const db = document.querySelector('.compare-label.dark');
    if (lb) lb.style.opacity = clamped < 12 ? '0.35' : '1';
    if (db) db.style.opacity = clamped > 88 ? '0.35' : '1';
  };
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

  const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  const switchThemeSmooth = (nextMode) => {
    if (!reducedMotion && typeof document.startViewTransition === 'function') {
      document.startViewTransition(() => applyTheme(nextMode, true));
    } else {
      applyTheme(nextMode, true);
    }
  };
  themeBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      if (root.getAttribute('data-theme') !== btn.dataset.setTheme) {
        switchThemeSmooth(btn.dataset.setTheme);
      }
    });
  });

  // Responsive dropdown menu for narrow viewports (≤760px)
  const menuBtn = document.getElementById('menu-btn');
  const mobileNav = document.getElementById('mobile-nav');
  const closeMobileNav = () => {
    if (!menuBtn || !mobileNav || mobileNav.hidden) return;
    mobileNav.hidden = true;
    menuBtn.setAttribute('aria-expanded', 'false');
  };
  if (menuBtn && mobileNav) {
    menuBtn.addEventListener('click', () => {
      const opening = mobileNav.hidden;
      mobileNav.hidden = !opening;
      menuBtn.setAttribute('aria-expanded', String(opening));
    });
    mobileNav.querySelectorAll('a').forEach((a) => {
      a.addEventListener('click', closeMobileNav);
    });
    document.addEventListener('click', (e) => {
      if (!mobileNav.hidden && !mobileNav.contains(e.target) && !menuBtn.contains(e.target)) {
        closeMobileNav();
      }
    });
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && !mobileNav.hidden) {
        closeMobileNav();
        menuBtn.focus();
      }
    });
    window.addEventListener('resize', () => {
      if (window.innerWidth > 760) closeMobileNav();
    }, { passive: true });
  }

  // #1 Interactive split slider input + reset + zoom button
  if (compareRange) {
    compareRange.addEventListener('input', () => setSplit(Number(compareRange.value), false));
  }
  if (compareReset) {
    compareReset.addEventListener('click', () => setSplit(50, true));
  }
  if (compareZoom && heroShot) {
    compareZoom.addEventListener('click', () => {
      if (!lightbox || !lightboxImg) return;
      lastTriggerEl = compareZoom;
      const isDark = root.getAttribute('data-theme') === 'dark';
      lightboxImg.src = isDark ? './assets/overview-dark.webp' : './assets/overview-light.webp';
      lightboxImg.alt = isDark ? 'TidyDrive 深色模式实机主界面' : 'TidyDrive 浅色模式实机主界面';
      lightbox.hidden = false;
      lockScroll();
      if (lightboxClose) lightboxClose.focus();
    });
  }
  setSplit(50, false);

  // #2 Interactive C-drive mock scan simulator
  const simScanBtn = document.getElementById('sim-scan-btn');
  const simResetBtn = document.getElementById('sim-reset-btn');
  const simList = document.getElementById('sim-list');
  const simActions = document.getElementById('sim-actions');
  const simCleanBtn = document.getElementById('sim-clean-btn');
  const simVaultBtn = document.getElementById('sim-vault-btn');
  const simVaultPill = document.getElementById('sim-vault-pill');
  const simStatus = document.getElementById('sim-status');
  const simUsageLabel = document.getElementById('sim-usage-label');
  const simFreeLabel = document.getElementById('sim-free-label');
  const simSegCache = document.getElementById('sim-seg-cache');
  const simSegVault = document.getElementById('sim-seg-vault');
  const treemapGrid = document.getElementById('treemap-grid');
  const treemapTip = document.getElementById('treemap-tip');
  const tmCache1 = document.getElementById('tm-cache1');
  const tmCache2 = document.getElementById('tm-cache2');
  const tmVault = document.getElementById('tm-vault');
  const tmFree = document.getElementById('tm-free');
  const tmFreeGb = document.getElementById('tm-free-gb');
  const TOTAL = 200.0;
  const BASE_USED = 174.7;
  let cleanedGb = 0;
  let vaulted = false;
  let scanTimer = null;
  let displayedUsed = BASE_USED;
  let meterRaf = 0;
  const cleanedKeys = new Set();

  const renderUsedNumbers = (used) => {
    const free = TOTAL - used;
    const pct = (Math.round((used / TOTAL) * 1000 + 1e-6) / 10).toFixed(1);
    if (simUsageLabel) simUsageLabel.textContent = `已用 ${used.toFixed(1)} GB / ${TOTAL.toFixed(1)} GB（${pct}%）`;
    if (simFreeLabel) simFreeLabel.textContent = `可用 ${free.toFixed(1)} GB`;
    if (tmFreeGb) tmFreeGb.textContent = `${free.toFixed(1)} GB`;
  };

  const tweenUsedNumbers = (targetUsed) => {
    cancelAnimationFrame(meterRaf);
    if (reducedMotion || Math.abs(targetUsed - displayedUsed) < 0.05) {
      displayedUsed = targetUsed;
      renderUsedNumbers(targetUsed);
      return;
    }
    const startVal = displayedUsed;
    const t0 = performance.now();
    const dur = 420;
    const step = (now) => {
      const p = Math.min(1, (now - t0) / dur);
      const eased = 1 - Math.pow(1 - p, 3);
      displayedUsed = startVal + (targetUsed - startVal) * eased;
      renderUsedNumbers(displayedUsed);
      if (p < 1) meterRaf = requestAnimationFrame(step);
      else { displayedUsed = targetUsed; renderUsedNumbers(targetUsed); }
    };
    meterRaf = requestAnimationFrame(step);
  };

  const updateTreemap = () => {
    const used = Math.max(100, BASE_USED - cleanedGb);
    const free = TOTAL - used;
    if (tmFree) {
      tmFree.dataset.tmGb = free.toFixed(1);
      tmFree.style.flexGrow = String(Math.max(0.72, (free / TOTAL) * 5.6));
    }
    if (tmCache1) tmCache1.classList.toggle('is-collapsed', cleanedKeys.has('cache1'));
    if (tmCache2) tmCache2.classList.toggle('is-collapsed', cleanedKeys.has('cache2'));
    if (tmVault) {
      tmVault.classList.toggle('is-vaulted', vaulted);
      const sp = tmVault.querySelector('strong');
      if (sp) sp.textContent = vaulted ? '已暂存 7 天' : '临时缓存';
      tmVault.dataset.tmNote = vaulted ? '点击模拟放回原位' : '点击切换 7 天暂存箱';
    }
  };

  if (simScanBtn && simList && simActions) {
    const updateMeter = () => {
      const used = Math.max(100, BASE_USED - cleanedGb);
      tweenUsedNumbers(used);
      const cacheLeft = Math.max(0, 6.2 - cleanedGb);
      if (simSegCache) simSegCache.style.width = `${(cacheLeft / TOTAL) * 100}%`;
      if (simSegVault) simSegVault.style.width = vaulted ? '0%' : '2.6%';
      updateTreemap();
    };
    const syncSimSelection = () => {
      if (!simCleanBtn || simCleanBtn.disabled) return;
      let sum = 0;
      simList.querySelectorAll('input[data-sim-gb]').forEach((cb) => {
        if (cb.checked && !cb.disabled) sum += Number(cb.dataset.simGb || 0);
      });
      if (simStatus) {
        simStatus.textContent = sum > 0
          ? `已勾选 ${sum.toFixed(1)} GB 安全缓存`
          : '当前未勾选任何项，点至少一项后再模拟清理';
      }
    };
    const cleanRowByKey = (key) => {
      const row = simList.querySelector(`[data-sim-row="${key}"]`);
      const cb = row?.querySelector('input[data-sim-gb]');
      if (!cb || cb.disabled || cleanedKeys.has(key)) return 0;
      cleanedKeys.add(key);
      const gb = Number(cb.dataset.simGb || 0);
      cb.checked = false;
      cb.disabled = true;
      row?.classList.add('done');
      return gb;
    };
    const toggleVault = () => {
      vaulted = !vaulted;
      updateMeter();
      if (simVaultPill) {
        simVaultPill.textContent = vaulted ? '暂存中 1/7 天' : '建议先存 7 天';
        simVaultPill.classList.toggle('safe', vaulted);
        simVaultPill.classList.toggle('warn', !vaulted);
      }
      if (simVaultBtn) simVaultBtn.textContent = vaulted ? '模拟放回原位' : '模拟先存 7 天';
      showToast(vaulted ? '已模拟放入 7 天暂存箱' : '已模拟放回原位');
    };
    simList.querySelectorAll('input[data-sim-gb]').forEach((cb) => {
      cb.addEventListener('change', syncSimSelection);
    });
    simScanBtn.addEventListener('click', () => {
      simScanBtn.disabled = true;
      simScanBtn.textContent = '扫描中…';
      treemapGrid?.classList.add('scanning');
      clearTimeout(scanTimer);
      scanTimer = setTimeout(() => {
        scanTimer = null;
        treemapGrid?.classList.remove('scanning');
        simList.hidden = false;
        simActions.hidden = false;
        simScanBtn.hidden = true;
        if (simResetBtn) simResetBtn.hidden = false;
        syncSimSelection();
      }, 420);
    });
    simCleanBtn?.addEventListener('click', () => {
      let sum = 0;
      ['cache1', 'cache2'].forEach((key) => {
        const row = simList.querySelector(`[data-sim-row="${key}"]`);
        const cb = row?.querySelector('input[data-sim-gb]');
        if (cb && cb.checked && !cb.disabled) sum += cleanRowByKey(key);
      });
      if (sum === 0) {
        showToast('请先勾选至少一项要模拟清理的缓存');
        return;
      }
      cleanedGb += sum;
      updateMeter();
      if (simStatus) simStatus.textContent = `✓ 已模拟移入 Windows 回收站 ${cleanedGb.toFixed(1)} GB，随时可找回`;
      if (cleanedKeys.size >= 2) simCleanBtn.disabled = true;
      showToast(`已模拟释放 ${sum.toFixed(1)} GB（演示）`);
    });
    simVaultBtn?.addEventListener('click', toggleVault);

    if (treemapGrid) {
      treemapGrid.querySelectorAll('.tm-block').forEach((blk) => {
        const showTip = () => {
          if (!treemapTip) return;
          const gb = Number(blk.dataset.tmGb || 0);
          const pct = ((gb / TOTAL) * 100).toFixed(1);
          treemapTip.textContent = `${blk.dataset.tmName} · ${gb.toFixed(1)} GB（${pct}%）· ${blk.dataset.tmNote}`;
        };
        blk.addEventListener('pointerenter', showTip);
        blk.addEventListener('focus', showTip);
        if (blk.tagName === 'BUTTON') {
          blk.addEventListener('click', () => {
            const act = blk.dataset.tmAction;
            if (act === 'cache1' || act === 'cache2') {
              const gb = cleanRowByKey(act);
              if (gb > 0) {
                cleanedGb += gb;
                if (simResetBtn) simResetBtn.hidden = false;
                updateMeter();
                if (simStatus) simStatus.textContent = `✓ 已模拟移入 Windows 回收站 ${cleanedGb.toFixed(1)} GB，随时可找回`;
                if (cleanedKeys.size >= 2 && simCleanBtn) simCleanBtn.disabled = true;
                showToast(`已模拟清理 ${gb.toFixed(1)} GB（演示）`);
              }
            } else if (act === 'vault') {
              if (simResetBtn) simResetBtn.hidden = false;
              toggleVault();
              showTip();
            } else {
              blk.classList.remove('is-pulse');
              void blk.offsetWidth;
              blk.classList.add('is-pulse');
              showToast(`${blk.dataset.tmName} · ${blk.dataset.tmNote}`);
            }
          });
        }
      });
      treemapGrid.addEventListener('pointerleave', () => {
        if (treemapTip) treemapTip.textContent = '悬停看占比，点彩色缓存块直接体验清理';
      });
    }

    simResetBtn?.addEventListener('click', () => {
      clearTimeout(scanTimer);
      scanTimer = null;
      treemapGrid?.classList.remove('scanning');
      cleanedGb = 0;
      vaulted = false;
      cleanedKeys.clear();
      updateMeter();
      simList.hidden = true;
      simActions.hidden = true;
      simResetBtn.hidden = true;
      simScanBtn.hidden = false;
      simScanBtn.disabled = false;
      simScanBtn.textContent = '模拟扫描 C 盘';
      if (simStatus) simStatus.textContent = '已自动勾选 6.2 GB 安全缓存';
      if (simCleanBtn) simCleanBtn.disabled = false;
      if (simVaultBtn) simVaultBtn.textContent = '模拟先存 7 天';
      if (simVaultPill) {
        simVaultPill.textContent = '建议先存 7 天';
        simVaultPill.classList.remove('safe');
        simVaultPill.classList.add('warn');
      }
      if (treemapTip) treemapTip.textContent = '悬停看占比，点彩色缓存块直接体验清理';
      simList.querySelectorAll('input[data-sim-gb]').forEach((cb) => {
        cb.disabled = false;
        cb.checked = true;
        cb.closest('.sim-row')?.classList.remove('done');
      });
    });
  }

  // #1 Scroll-driven damped lerp perspective un-tilt on Hero compare bezel (0% idle CPU)
  const compareBezel = document.querySelector('.compare-bezel');
  let heroDragging = false;
  if (compareBezel && !reducedMotion) {
    let curRx = 5.2;
    let curSc = 0.974;
    let targetRx = 5.2;
    let targetSc = 0.974;
    let rafId = 0;
    const applyBezel = () => {
      compareBezel.style.setProperty('--tilt-rx', `${curRx.toFixed(3)}deg`);
      compareBezel.style.setProperty('--hero-scale', curSc.toFixed(4));
    };
    const computeTarget = () => {
      if (heroDragging) { targetRx = 0; targetSc = 1; return; }
      const p = Math.max(0, Math.min(1, window.scrollY / 280));
      targetRx = (1 - p) * 5.2;
      targetSc = 0.974 + p * 0.026;
    };
    const stepLerp = () => {
      curRx += (targetRx - curRx) * 0.16;
      curSc += (targetSc - curSc) * 0.16;
      if (Math.abs(targetRx - curRx) < 0.02 && Math.abs(targetSc - curSc) < 0.0004) {
        curRx = targetRx;
        curSc = targetSc;
        applyBezel();
        rafId = 0;
        return;
      }
      applyBezel();
      rafId = requestAnimationFrame(stepLerp);
    };
    const queueHeroTilt = () => {
      computeTarget();
      if (!rafId) rafId = requestAnimationFrame(stepLerp);
    };
    window.addEventListener('scroll', queueHeroTilt, { passive: true });
    compareRange?.addEventListener('pointerdown', () => { heroDragging = true; queueHeroTilt(); });
    window.addEventListener('pointerup', () => { if (heroDragging) { heroDragging = false; queueHeroTilt(); } });
    computeTarget();
    curRx = targetRx;
    curSc = targetSc;
    applyBezel();
  }

  // Subtle magnetic pull on primary Hero CTA (desktop fine pointer only)
  const primaryCta = document.getElementById('primary-download');
  if (primaryCta && !reducedMotion && window.matchMedia('(hover: hover) and (pointer: fine)').matches) {
    primaryCta.addEventListener('pointermove', (e) => {
      const r = primaryCta.getBoundingClientRect();
      const nx = (e.clientX - (r.left + r.width / 2)) / (r.width / 2);
      const ny = (e.clientY - (r.top + r.height / 2)) / (r.height / 2);
      primaryCta.style.setProperty('--mag-x', `${(nx * 3.5).toFixed(2)}px`);
      primaryCta.style.setProperty('--mag-y', `${(ny * 2.2).toFixed(2)}px`);
    });
    primaryCta.addEventListener('pointerleave', () => {
      primaryCta.style.setProperty('--mag-x', '0px');
      primaryCta.style.setProperty('--mag-y', '0px');
    });
  }

  // #2 Subtle acrylic tilt + diagonal specular sheen (desktop fine pointer only)
  if (!reducedMotion && window.matchMedia('(hover: hover) and (pointer: fine)').matches) {
    document.querySelectorAll('.spotlight').forEach((card) => {
      const tiltAble = card.matches('.bento-card, .bento-tile, .panel');
      const maxDeg = card.matches('.bento-tile') ? 2.1 : 1.1;
      card.addEventListener('pointermove', (e) => {
        const r = card.getBoundingClientRect();
        const x = e.clientX - r.left;
        const y = e.clientY - r.top;
        card.style.setProperty('--mx', `${x}px`);
        card.style.setProperty('--my', `${y}px`);
        const nx = Math.max(-1, Math.min(1, (x / r.width) * 2 - 1));
        const ny = Math.max(-1, Math.min(1, (y / r.height) * 2 - 1));
        card.style.setProperty('--glare-x', `${(nx * 28).toFixed(1)}%`);
        if (tiltAble) {
          card.classList.add('is-tilting');
          card.style.setProperty('--ry', `${(nx * maxDeg).toFixed(2)}deg`);
          card.style.setProperty('--rx', `${(-ny * maxDeg).toFixed(2)}deg`);
        }
      });
      if (tiltAble) {
        card.addEventListener('pointerleave', () => {
          card.classList.remove('is-tilting');
          card.style.setProperty('--rx', '0deg');
          card.style.setProperty('--ry', '0deg');
        });
      }
    });
  }

  // #4 Thin navbar scroll progress line
  const headerEl = document.querySelector('.site-header');
  if (headerEl) {
    const syncScroll = () => {
      const max = Math.max(1, document.documentElement.scrollHeight - window.innerHeight);
      const p = Math.max(0, Math.min(1, window.scrollY / max));
      headerEl.style.setProperty('--scroll-p', p.toFixed(4));
      headerEl.classList.toggle('is-scrolled', window.scrollY > 24);
    };
    window.addEventListener('scroll', syncScroll, { passive: true });
    window.addEventListener('resize', syncScroll, { passive: true });
    syncScroll();
  }

  // #5 Keyboard shortcuts: T (theme), D (download), V (video)
  document.addEventListener('keydown', (e) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const tag = (e.target && e.target.tagName) ? e.target.tagName.toLowerCase() : '';
    if (tag === 'input' || tag === 'textarea' || tag === 'select' || e.target?.isContentEditable) return;
    const anyModal = (lightbox && !lightbox.hidden) || (videoModal && !videoModal.hidden);
    if (anyModal) return;
    const k = e.key.toLowerCase();
    if (k === 't') {
      const next = root.getAttribute('data-theme') === 'dark' ? 'light' : 'dark';
      switchThemeSmooth(next);
      showToast(next === 'dark' ? '已切换至深色模式' : '已切换至浅色模式');
    } else if (k === 'd') {
      document.getElementById('download')?.scrollIntoView({ behavior: 'smooth' });
    } else if (k === 'v') {
      openVideoAt(0, document.querySelector('[data-open-video="0"]'));
    }
  });

  // #6 Subtle scroll reveal + spec count-up
  const runCountUp = (el) => {
    if (reducedMotion || el.dataset.counted) return;
    el.dataset.counted = '1';
    const target = Number(el.dataset.countTo);
    const decimals = Number(el.dataset.countDecimals || 0);
    const suffix = el.dataset.countSuffix || '';
    if (!Number.isFinite(target)) return;
    const t0 = performance.now();
    const dur = 680;
    const step = (now) => {
      const p = Math.min(1, (now - t0) / dur);
      const eased = 1 - Math.pow(1 - p, 3);
      el.textContent = `${(target * eased).toFixed(decimals)}${suffix}`;
      if (p < 1) requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  };
  const revealEls = document.querySelectorAll('.reveal');
  if ('IntersectionObserver' in window && !reducedMotion) {
    const revIo = new IntersectionObserver((entries, obs) => {
      entries.forEach((entry) => {
        if (entry.isIntersecting) {
          entry.target.classList.add('in-view');
          entry.target.querySelectorAll('[data-count-to]').forEach(runCountUp);
          obs.unobserve(entry.target);
        }
      });
    }, { threshold: 0.05 });
    revealEls.forEach((el) => revIo.observe(el));
  } else {
    revealEls.forEach((el) => el.classList.add('in-view'));
  }

  // Click any real app screenshot to zoom (with scroll lock & focus restore)
  const closeLightbox = () => {
    if (!lightbox || lightbox.hidden) return;
    lightbox.hidden = true;
    unlockScroll();
    restoreFocus();
  };
  document.querySelectorAll('.feature-media img').forEach((img) => {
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

  // WeChat/QQ, Mobile & Non-Windows Desktop (macOS / Linux) hints
  const ua = navigator.userAgent || '';
  const qp = new URLSearchParams(window.location.search);
  const preview = qp.get('preview');
  const isWeChatOrQQ = /MicroMessenger|MQQBrowser|\bQQ\//i.test(ua) || preview === 'wechat';
  const isMobile = /Android|iPhone|iPad|iPod|HarmonyOS/i.test(ua) || preview === 'mobile';
  const isNonWinDesktop = (!isMobile && /\b(Macintosh|Mac OS X|X11; Linux|Ubuntu|Fedora|CrOS)\b/i.test(ua) && !/Windows/i.test(ua)) || preview === 'mac';
  const wechatBanner = document.getElementById('wechat-banner');
  const mobileBanner = document.getElementById('mobile-banner');
  const desktopOsBanner = document.getElementById('desktop-os-banner');
  if (isWeChatOrQQ && wechatBanner) wechatBanner.hidden = false;
  else if (isMobile && mobileBanner) mobileBanner.hidden = false;
  else if (isNonWinDesktop && desktopOsBanner) desktopOsBanner.hidden = false;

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
      const specSizeEl = document.getElementById('spec-size');
      const m = /^(\d+(?:\.\d+)?)\s*(.*)$/.exec(size.trim());
      if (specSizeEl && m) {
        specSizeEl.dataset.countTo = m[1];
        specSizeEl.dataset.countDecimals = (m[1].split('.')[1] || '').length;
        specSizeEl.dataset.countSuffix = m[2] ? ` ${m[2].trim()}` : '';
      }
      setText('tbl-size', bytes ? `${size}（${bytes} 字节）` : size);
    }
    if (data.fileName) setText('tbl-file', data.fileName);
    if (data.systemReq) setText('tbl-sys', `${data.systemReq.replace(/\(x64\)/i, '(64 位)')}，双击即用`);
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
      setText('dl-source-desc', '默认走国内高速下载；如果打不开，可以换用旁边的 GitHub 备用链接。');
      setText('meta-line', `${data.fileName || 'TidyDrive-Glass-win64.exe'} · ${size || '5.41 MB'} · 免安装`);
      const metaLinks = document.getElementById('hero-meta-links');
      if (metaLinks) {
        metaLinks.textContent = '';
        appendSafeLink(metaLinks, dl.githubRelease, 'GitHub 备链');
        if (dl.backupPan) appendSafeLink(metaLinks, dl.backupPan, '网盘备用');
        appendSafeLink(metaLinks, dl.githubReleasePage, '全部版本');
      } else {
        const meta = document.getElementById('hero-meta');
        if (meta) {
          meta.textContent = '';
          const span = document.createElement('span');
          span.textContent = `${data.fileName || 'TidyDrive-Glass-win64.exe'} · ${size || '5.41 MB'} · 免安装`;
          meta.appendChild(span);
          appendSafeLink(meta, dl.githubRelease, 'GitHub 备链');
          if (dl.backupPan) appendSafeLink(meta, dl.backupPan, '网盘备用');
          appendSafeLink(meta, dl.githubReleasePage, '全部版本');
        }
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
    setHref('mobile-nav-repo', dl.repoUrl);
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
  let pendingSeekHandler = null;
  const closeVideoModal = () => {
    if (!videoModal || videoModal.hidden) return;
    videoModal.hidden = true;
    if (demoVideo) {
      if (pendingSeekHandler) {
        demoVideo.removeEventListener('loadedmetadata', pendingSeekHandler);
        pendingSeekHandler = null;
      }
      demoVideo.pause();
    }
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
    if (pendingSeekHandler) {
      demoVideo.removeEventListener('loadedmetadata', pendingSeekHandler);
      pendingSeekHandler = null;
    }
    videoModal.hidden = false;
    lockScroll();
    // Focus video element (not Close) so pressing Space toggles play/pause instead of closing modal
    demoVideo.focus();
    const seekAndPlay = () => {
      pendingSeekHandler = null;
      try {
        if (Number.isFinite(sec) && sec >= 0) demoVideo.currentTime = sec;
      } catch {}
      demoVideo.play().catch(() => {});
    };
    if (demoVideo.readyState >= 1) {
      seekAndPlay();
    } else {
      pendingSeekHandler = seekAndPlay;
      demoVideo.addEventListener('loadedmetadata', pendingSeekHandler, { once: true });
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

  // Navbar active section scrollspy (synced across desktop + mobile popover)
  const navLinks = [...document.querySelectorAll('.nav-links a[href^="#"], .mobile-nav a[href^="#"]')];
  if ('IntersectionObserver' in window && navLinks.length) {
    const ids = [...new Set(navLinks.map((a) => a.getAttribute('href').slice(1)))];
    const io = new IntersectionObserver((entries) => {
      entries.forEach((entry) => {
        if (entry.isIntersecting) {
          navLinks.forEach((a) => {
            a.classList.toggle('active', a.getAttribute('href') === `#${entry.target.id}`);
          });
        }
      });
    }, { rootMargin: '-25% 0px -60% 0px', threshold: 0 });
    ids.forEach((id) => {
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
  ['primary-download', 'nav-download', 'dl-primary-btn', 'dl-alt-btn'].forEach((id) => {
    document.getElementById(id)?.addEventListener('click', () => {
      const fileLabel = document.getElementById('tbl-file')?.textContent?.trim() || 'TidyDrive-Glass-win64.exe';
      showToast(`正在开始下载 ${fileLabel}…`);
      if (id === 'dl-alt-btn') return;
      let seen = false;
      try { seen = sessionStorage.getItem(NUDGE_KEY) === '1'; } catch {}
      if (!seen && starNudge) starNudge.hidden = false;
    });
  });

  // Load GitHub stats from static ./stats.json (fast in Mainland China, no browser API timeout)
  // Only show Star count once it reaches minStarDisplay (default 10) so early self-star stays clean.
  const applyStats = (stats) => {
    if (!stats || typeof stats !== 'object') return;
    const minStars = Number.isFinite(stats.minStarDisplay) ? stats.minStarDisplay : 10;
    const stars = Number(stats.stars);
    if (Number.isFinite(stars) && stars >= minStars) {
      document.querySelectorAll('[data-star-count]').forEach((el) => {
        el.textContent = stars.toLocaleString('en-US');
        el.hidden = false;
      });
    }
  };
  if (window.location.protocol !== 'file:') {
    fetch('./stats.json', { cache: 'no-cache' })
      .then((res) => (res.ok ? res.json() : null))
      .then(applyStats)
      .catch(() => {});
  }

  if (window.location.protocol !== 'file:') {
    fetch('./latest.json', { cache: 'no-cache' })
      .then((res) => (res.ok ? res.json() : null))
      .then(applyRelease)
      .catch(() => {});
  }
})();
