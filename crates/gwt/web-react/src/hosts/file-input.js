// The picked file. The input is cleared, so picking the same file again counts.
export function takeFile(input) {
  const [file] = input.files;
  input.value = "";
  return file;
}

// Opens the system's own file dialog, from a button that is no file input.
export function chooseFiles(document, onFiles) {
  const input = document.createElement("input");
  input.type = "file";
  input.multiple = true;
  input.addEventListener("change", () => {
    const files = Array.from(input.files || []);
    if (files.length) onFiles(files);
  }, { once: true });
  input.click();
}
