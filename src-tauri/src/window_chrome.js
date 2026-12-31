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
      '.edge{position:absolute;pointer-events:auto;z-index:2}</style>',
      '<div class="bar">',
      '<button data-action="minimize" aria-label="Minimize" title="Minimize"><svg viewBox="0 0 12 12"><path d="M1 6h10"/></svg></button>',
      '<button data-action="maximize" aria-label="Maximize or restore" title="Maximize or restore"><svg viewBox="0 0 12 12"><rect x="1.5" y="1.5" width="9" height="9"/></svg></button>',
      '<button class="close" data-action="close" aria-label="Close to tray" title="Close to tray"><svg viewBox="0 0 12 12"><path d="M1 1l10 10M11 1L1 11"/></svg></button></div>',
      edges.map(edge => '<div class="edge" data-edge="' + edge + '"></div>').join('')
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
    document.documentElement.appendChild(host);
    const style = document.createElement('style');
    style.textContent = 'html{padding-top:36px!important;box-sizing:border-box!important;background:#181818!important}';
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
