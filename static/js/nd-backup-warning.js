// The "Automatic backup failed" banner: Dismiss hides it until a backup fails again (the server remembers, so it is gone on every device).
(function () {
    var button = document.querySelector('.nd-backup-dismiss');
    if (!button) return;
    button.addEventListener('click', function () {
        button.disabled = true;
        fetch('/api/backups/auto/dismiss', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ token: button.dataset.token }) })
            .then(function (r) {
                if (!r.ok) throw new Error(r.status);
                button.closest('.nd-backup-warning').remove();
            })
            .catch(function () { button.disabled = false; });
    });
})();
