// A native disclosure keeps its own open state, so a choice inside it closes
// the element instead of a copy of that state.
export function closeDisclosure(inside) {
  const details = inside?.closest("details");
  if (details) details.open = false;
}
