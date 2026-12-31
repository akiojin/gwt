// Read one gwt code with the phone's camera. Pictures never leave the phone.

const EVERY_MS = 150;
const LONGEST_SIDE = 960;

async function reader() {
  if ("BarcodeDetector" in globalThis) {
    const formats = await BarcodeDetector.getSupportedFormats().catch(() => []);
    if (formats.includes("qr_code")) {
      const detector = new BarcodeDetector({ formats: ["qr_code"] });
      return async canvas => (await detector.detect(canvas)).map(found => found.rawValue);
    }
  }
  await import("./vendor/jsQR.js");
  return async (canvas, context) => {
    const { data, width, height } = context.getImageData(0, 0, canvas.width, canvas.height);
    const found = globalThis.jsQR(data, width, height, { inversionAttempts: "dontInvert" });
    return found ? [found.data] : [];
  };
}

/// The first text `accepts` takes in a picture the person chose, or `null`.
/// The picture is only read here; it is neither kept nor sent.
export async function readPicture(file, accepts) {
  const picture = await createImageBitmap(file);
  try {
    const read = await reader();
    const canvas = document.createElement("canvas");
    const context = canvas.getContext("2d", { willReadFrequently: true });
    const longest = Math.max(picture.width, picture.height);
    // A code that fills a small part needs the full size, a large one less.
    for (const side of [Math.min(longest, 2_560), 1_600, LONGEST_SIDE]) {
      if (side > longest) continue;
      canvas.width = Math.max(1, Math.round((picture.width * side) / longest));
      canvas.height = Math.max(1, Math.round((picture.height * side) / longest));
      context.drawImage(picture, 0, 0, canvas.width, canvas.height);
      const found = (await read(canvas, context)).find(accepts);
      if (found) return found;
    }
    return null;
  } finally {
    picture.close();
  }
}

/// Show the camera in `video` and resolve to the first text `accepts` takes.
/// Rejects with the browser's own error when the camera cannot be used.
export async function scan(video, accepts, signal) {
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: false,
    video: { facingMode: { ideal: "environment" }, width: { ideal: 1280 } },
  });
  try {
    signal.throwIfAborted();
    video.srcObject = stream;
    await video.play();
    const read = await reader();
    const canvas = document.createElement("canvas");
    const context = canvas.getContext("2d", { willReadFrequently: true });
    for (;;) {
      signal.throwIfAborted();
      const scale = Math.min(1, LONGEST_SIDE / Math.max(video.videoWidth, video.videoHeight, 1));
      canvas.width = Math.max(1, Math.round(video.videoWidth * scale));
      canvas.height = Math.max(1, Math.round(video.videoHeight * scale));
      context.drawImage(video, 0, 0, canvas.width, canvas.height);
      const found = (await read(canvas, context)).find(accepts);
      if (found) return found;
      await new Promise(resolve => setTimeout(resolve, EVERY_MS));
    }
  } finally {
    for (const track of stream.getTracks()) track.stop();
    video.srcObject = null;
  }
}
