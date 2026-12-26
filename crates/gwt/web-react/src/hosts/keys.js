// Enter sends, Shift+Enter starts a new line, and an Enter that ends a
// conversion (Japanese and others) does neither.
export const sendsOnEnter = event =>
  event.key === "Enter" && !event.shiftKey && !event.nativeEvent?.isComposing && event.keyCode !== 229;
