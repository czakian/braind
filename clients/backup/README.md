# Nightly backup

`braind backup --repo <checkout> --store <rclone-path>` archives every brain
that changed since the last run, beside the running daemon. The archives are
Git LFS files: a git repository holds the pointers, and an rclone remote holds
the bytes. Nothing is committed when nothing changed. How it works, and in what
order it publishes, is described in `crates/braind/src/backup.rs`.

It needs git, git-lfs, rclone, tar and zstd.

## Set up

1. Create a **private** repository. Archives hold everything a brain holds,
   transcript-derived records included.
2. Make a checkout for the backup alone, on its own branch, whose
   `.gitattributes` has
   `snapshots/**/*.tar.zst filter=lfs diff=lfs merge=lfs -text`. The units
   expect it at `~/.local/share/braind-backup`.
3. Put `BRAIND_BACKUP_STORE=<remote>:<directory>` in
   `~/.config/braind/backup.env`.
4. Install the units:

   ```
   install -m644 clients/backup/braind-backup.{service,timer} ~/.config/systemd/user/
   systemctl --user daemon-reload
   systemctl --user enable --now braind-backup.timer
   systemctl --user start braind-backup.service   # the first backup
   ```

## Hearing about failures

Every run, changes or not, replaces the repository's `status` branch with one
commit whose `status.json` has `ok`, `at` and the error. Check it from
somewhere else, such as a scheduled GitHub workflow that fails when `ok` is
false or `at` is old: that also catches a host that is off.

## Google Drive logins that expire weekly

A Google OAuth client whose consent screen has the publishing status "Testing"
gets refresh tokens that expire after 7 days. Publish the app (Google Cloud
console, Google Auth Platform, Audience, Publish app), then log in once more
with `rclone config reconnect <remote>:`, because tokens issued while testing
keep their expiry.

## Restore

With the daemon stopped, extract `snapshots/<brain>.tar.zst` into
`~/.braind/brains/<brain>/` after moving its old `state.sqlite*` and
`knowledge.lance` aside. Brains nest, so leave the other directories alone.
