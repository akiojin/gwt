// A number of bytes as a person reads it, in the units of the system's own file
// manager: 1 kB is 1000 bytes.
export function sizeInWords(bytes) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  const at = bytes > 0 ? Math.min(Math.floor(Math.log10(bytes) / 3), units.length - 1) : 0;
  return `${(bytes / 1000 ** at).toFixed(at < 3 ? 0 : 1)} ${units[at]}`;
}
