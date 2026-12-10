let _lightboxReturnFocus = null;
function openLightbox(src, alt, caption) {
  if (!src) return;
  // a picture the GM sent to the players comes with the words they typed (title / description), read under it
  var cap = document.getElementById('lightbox-caption');
  if (cap) { cap.textContent = caption || ''; cap.hidden = !caption; }
  _lightboxReturnFocus = document.activeElement;
  // An upload is shown at display size (2,560 px, ?display=1 - a large original can be 5-10x the bytes); "Full size", zooming in past it
  // or "Always open at full size" load the original in place (static/js/nd-base-lightbox.js - zoom, pan, actual size).
  var big = /^\/uploads\/(?!maps\/)[^?#]+\.(jpe?g|png|webp|avif)$/i.test(src) && !/_(thumb|display)\.(webp|avif)$/i.test(src);
  document.getElementById('lightbox-img').alt = alt || '';
  if (window.ndLightbox) ndLightbox.open(src, big); else document.getElementById('lightbox-img').src = big ? src + '?display=1' : src;
  document.getElementById('lightbox-overlay').classList.add('open');
  document.body.style.overflow = 'hidden';
  document.querySelector('.lightbox-close').focus();
}
function closeLightbox() {
  document.getElementById('lightbox-overlay').classList.remove('open');
  if (window.ndLightbox) ndLightbox.close();
  document.getElementById('lightbox-img').src = '';
  var cap = document.getElementById('lightbox-caption');
  if (cap) { cap.textContent = ''; cap.hidden = true; }
  document.body.style.overflow = '';
  if (_lightboxReturnFocus && document.body.contains(_lightboxReturnFocus)) _lightboxReturnFocus.focus();
  _lightboxReturnFocus = null;
}
document.addEventListener('keydown', e => {
  if (e.key === 'Escape') closeLightbox();
});
