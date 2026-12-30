// Folders as a person writes them. gwt says how the places of this computer are
// written, `~/Workspace` for a folder that is linked there (home_path.rs). The
// paths themselves stay as they are: they are keys, and compared.
let places = [];

const steps = path => String(path ?? "").replace(/[\\/]+/g, "/").replace(/(.)\/$/, "$1");

export function setPlaceNames(names) {
  places = (Array.isArray(names) ? names : []).map(({ path, shown }) => ({ path: steps(path), shown }))
    .sort((a, b) => b.path.length - a.path.length);
}

export function shownPath(path) {
  const whole = steps(path);
  const place = places.find(({ path: at }) => at && (whole === at || whole.startsWith(`${at}/`)));
  return place ? `${place.shown}${whole.slice(place.path.length)}` : String(path ?? "");
}
