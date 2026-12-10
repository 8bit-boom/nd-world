    // Applied before first paint so there's no flash of the wrong theme/scale.
    (function(){
      try {
        var d = document.documentElement;      // the account's choice (rendered into <html>) wins over this browser's, which wins over the default
        d.dataset.theme = d.dataset.acctTheme || localStorage.getItem('nd_theme') || 'dark';
        d.dataset.scale = d.dataset.acctScale || localStorage.getItem('nd_ui_scale') || '100';
      } catch(e) {}
    })();
  
