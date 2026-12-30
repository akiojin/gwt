# Persistence boundary (repository)

## Use it when

Something is stored and read again later, above all when two processes or two versions of the program use it.

## Leave it out when

The data lives only while the program runs.

## Smallest correct form

- One module owns the file or the table: its path, its format, its lock and its migration.
- It gives and takes types of the domain. Nobody else sees the stored form.
- A write replaces the whole record at once, so a crash leaves the old one or the new one.
- What was not understood is kept or reported, never dropped in silence. An older version of the format is still read.

## Examples

- Rust, in gwt: `crates/gwt-records/src/store.rs` (`pub fn append`) owns a journal and its snapshots.
- Rust, in gwt: `crates/gwt-github/src/cache.rs` (`write_atomic`) writes beside the file and renames.
- JavaScript, in gwt: `crates/gwt/web/notification-storage.js` (`createNotificationStorage`) is the only reader and writer of the saved notices.
- Unity: one `SaveRepository` reads and writes the save file and upgrades old versions.
- Python: one repository class per aggregate; the rest of the code has no SQL.

## Common mistakes

- A second place that parses the file for one field.
- Read, change and write without a lock, which loses the change of another process.
- Treating an unreadable file as an empty one, and then saving the empty one.

## How a test shows it

Write, read back and compare. Read a file of the previous version. Stop between the steps of a write and read again.
