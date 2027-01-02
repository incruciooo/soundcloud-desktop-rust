(() => {
  if (window.top !== window) return;
  const send = action => window.chrome?.webview?.postMessage('sc-window:' + action);
  function mount() {
    if (!document.documentElement || document.getElementById('sc-desktop-chrome')) return;
    const host = document.createElement('div');
    host.id = 'sc-desktop-chrome';
    const shadow = host.attachShadow({ mode: 'closed' });
    const edges = ['north','south','east','west','northeast','northwest','southeast','southwest'];
    shadow.innerHTML = [
      '<style>',
      ':host{all:initial;position:fixed;inset:0;z-index:2147483647;pointer-events:none}',
      '.bar{position:absolute;top:0;left:0;right:0;height:36px;background:#181818;display:flex;justify-content:flex-end;user-select:none;pointer-events:auto}',
      'button{width:46px;height:36px;border:0;background:transparent;color:#eee;display:grid;place-items:center;padding:0}',
      'button:hover{background:#303030}button.close:hover{background:#c42b1c;color:white}',
      'button:focus-visible{outline:2px solid white;outline-offset:-3px}',
      'svg{width:12px;height:12px;stroke:currentColor;fill:none;stroke-width:1.2}',
      '.edge{position:absolute;pointer-events:auto;z-index:2}',
      '.scroll-thumb{position:absolute;top:0;right:4px;width:6px;height:32px;border-radius:3px;background:rgba(150,150,150,.68);box-shadow:0 0 0 1px rgba(0,0,0,.22);opacity:0;transition:opacity .18s ease;pointer-events:none;z-index:1;will-change:transform,height,opacity}',
      '.scroll-thumb.visible{opacity:1}</style>',
      '<div class="bar">',
      '<button data-action="minimize" aria-label="Minimize" title="Minimize"><svg viewBox="0 0 12 12"><path d="M1 6h10"/></svg></button>',
      '<button data-action="maximize" aria-label="Maximize or restore" title="Maximize or restore"><svg viewBox="0 0 12 12"><rect x="1.5" y="1.5" width="9" height="9"/></svg></button>',
      '<button class="close" data-action="close" aria-label="Close to tray" title="Close to tray"><svg viewBox="0 0 12 12"><path d="M1 1l10 10M11 1L1 11"/></svg></button></div>',
      edges.map(edge => '<div class="edge" data-edge="' + edge + '"></div>').join(''),
      '<div class="scroll-thumb"></div>'
    ].join('');
    const edgeStyles = {
      north:'top:0;left:6px;right:6px;height:4px;cursor:n-resize',
      south:'bottom:0;left:6px;right:6px;height:4px;cursor:s-resize',
      west:'left:0;top:6px;bottom:6px;width:4px;cursor:w-resize',
      east:'right:0;top:6px;bottom:6px;width:4px;cursor:e-resize',
      northwest:'top:0;left:0;width:6px;height:6px;cursor:nw-resize',
      northeast:'top:0;right:0;width:6px;height:6px;cursor:ne-resize',
      southwest:'bottom:0;left:0;width:6px;height:6px;cursor:sw-resize',
      southeast:'bottom:0;right:0;width:6px;height:6px;cursor:se-resize'
    };
    shadow.querySelectorAll('.edge').forEach(edge => {
      edge.style.cssText = edgeStyles[edge.dataset.edge];
      edge.addEventListener('mousedown', event => {
        if (event.button === 0) { event.preventDefault(); send('resize:' + edge.dataset.edge); }
      });
    });
    shadow.querySelector('.bar').addEventListener('mousedown', event => {
      if (event.button !== 0 || event.target.closest('button')) return;
      event.preventDefault();
      send(event.detail === 2 ? 'maximize' : 'drag');
    });
    shadow.querySelectorAll('[data-action]').forEach(button =>
      button.addEventListener('click', () => send(button.dataset.action)));
    window.addEventListener('sc-window-maximized', event => {
      shadow.querySelectorAll('.edge').forEach(edge => edge.style.display = event.detail ? 'none' : '');
    });
    const scrollThumb = shadow.querySelector('.scroll-thumb');
    let hideTimer = 0;
    window.addEventListener('scroll', event => {
      const target = event.target;
      const scroller = target === document || target === window
        ? (document.scrollingElement || document.documentElement)
        : target;
      if (!scroller || scroller.nodeType !== 1) return;
      const viewport = scroller.clientHeight;
      const content = scroller.scrollHeight;
      if (viewport <= 0 || content <= viewport + 4) return;
      const trackTop = 44;
      let trackBottom = window.innerHeight - 10;
      const player = document.querySelector('.playControls');
      if (player) {
        const playerRect = player.getBoundingClientRect();
        if (playerRect.height > 0 && playerRect.top > trackTop + 80 && playerRect.top <= window.innerHeight) {
          trackBottom = Math.floor(playerRect.top) - 6;
        }
      }
      const trackHeight = Math.max(80, trackBottom - trackTop);
      const thumbHeight = Math.max(32, Math.min(trackHeight, Math.round(trackHeight * viewport / content)));
      const progress = Math.min(1, Math.max(0, scroller.scrollTop / Math.max(1, content - viewport)));
      scrollThumb.style.height = thumbHeight + 'px';
      scrollThumb.style.transform = 'translateY(' + Math.round(trackTop + (trackHeight - thumbHeight) * progress) + 'px)';
      scrollThumb.classList.add('visible');
      if (hideTimer) clearTimeout(hideTimer);
      hideTimer = window.setTimeout(() => scrollThumb.classList.remove('visible'), 900);
    }, true);
    window.addEventListener('resize', () => scrollThumb.classList.remove('visible'));
    document.documentElement.appendChild(host);
    const style = document.createElement('style');
    style.textContent = [
      'html{padding-top:36px!important;box-sizing:border-box!important;background:#181818!important}',
      '*{scrollbar-width:none!important;-ms-overflow-style:none!important}',
      '*::-webkit-scrollbar{width:0!important;height:0!important;display:none!important}'
    ].join('');
    document.documentElement.appendChild(style);
    const header = document.querySelector('.header');
    if (header && ['fixed','sticky'].includes(getComputedStyle(header).position)) {
      header.style.setProperty('top','36px','important');
    }
    send('state');
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', mount, {once:true});
  else mount();
})();
