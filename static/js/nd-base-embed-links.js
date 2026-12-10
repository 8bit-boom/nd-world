// Keep ?embed=1 through every in-panel navigation: links and form actions
// inside a floated panel are rewritten on interaction (capture phase, so
// they work for nodes added later — ndLiveRefetch swaps, AI-rendered lists,
// anything), so a floated page never "escapes" into full-chrome rendering
// mid-session. External/target=_blank links are left alone.
(function(){
  function ndEmbedUrl(u) {
    try {
      var url = new URL(u, location.origin);
      if (url.origin !== location.origin) return null;
      if (url.searchParams.get('embed') === '1') return null;
      url.searchParams.set('embed', '1');
      return url.pathname + url.search + url.hash;
    } catch (e) { return null; }
  }
  document.addEventListener('click', function(e){
    var a = e.target.closest && e.target.closest('a[href^="/"]');
    if (!a || a.target === '_blank') return;
    var fresh = ndEmbedUrl(a.getAttribute('href'));
    if (fresh) a.setAttribute('href', fresh);
  }, true);
  document.addEventListener('submit', function(e){
    var f = e.target;
    if (!f || !f.getAttribute || !f.getAttribute('action')) return;
    var fresh = ndEmbedUrl(f.getAttribute('action'));
    if (fresh) f.setAttribute('action', fresh);
  }, true);
})();
