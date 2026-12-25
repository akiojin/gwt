// The picked file. The input is cleared, so picking the same file again counts.
export function takeFile(input) {
  const [file] = input.files;
  input.value = "";
  return file;
}
