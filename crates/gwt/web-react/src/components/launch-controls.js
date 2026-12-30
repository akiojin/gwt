// Which control a launch setting gets, and where a slider stands. No markup.
const MAX_SEGMENTS = 4;
const MAX_LABEL_LENGTH = 16;

// Few short choices stand side by side, one tap each. Many or long ones, such
// as the agents once custom ones are added, go into a dropdown.
export function chooseLaunchControlKind(options) {
  const list = Array.isArray(options) ? options : [];
  if (list.length < 2 || list.length > MAX_SEGMENTS) return "select";
  return list.some(option => (option?.label ?? "").length > MAX_LABEL_LENGTH) ? "select" : "segmented";
}

// "auto" is a mode of its own, not the weakest step: it leaves the scale, and
// the slider then waits at a middle step to go back to.
export function reasoningSliderModel(options, selectedValue) {
  const list = Array.isArray(options) ? options : [];
  const autoOption = list.find(option => option?.value === "auto") ?? null;
  const stops = list.filter(option => option?.value !== "auto");
  const isAuto = selectedValue === "auto" && Boolean(autoOption);
  const found = stops.findIndex(option => option?.value === selectedValue);
  const ordinalIndex = found >= 0 ? found : stops.length ? Math.floor((stops.length - 1) / 2) : 0;
  const active = isAuto ? autoOption : stops[ordinalIndex];
  return { stops, autoOption, hasAuto: Boolean(autoOption), isAuto, ordinalIndex,
    activeValue: active?.value ?? null, activeDescription: active?.description ?? "" };
}
