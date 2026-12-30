// A QR code of a short text, drawn as one SVG path (ISO/IEC 18004: byte mode,
// error correction level L, versions 1 to 20). Used to hand a phone its
// pairing code (Issue #6476); the text never leaves this page.

const MAX_VERSION = 20;
// Level L, indexed by version.
const EC_PER_BLOCK = [0, 7, 10, 15, 20, 26, 18, 20, 24, 30, 18, 20, 24, 26, 30, 22, 24, 28, 30, 28, 28];
const BLOCKS = [0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 4, 4, 4, 4, 4, 6, 6, 6, 6, 7, 8];
const LEVEL_L = 1;
const QUIET_ZONE = 4;

const sizeOf = version => version * 4 + 17;
const bit = (value, index) => ((value >>> index) & 1) !== 0;

function alignmentCentres(version) {
  if (version === 1) return [];
  const count = Math.floor(version / 7) + 2;
  const step = Math.ceil((version * 4 + 4) / (count * 2 - 2)) * 2;
  const centres = [6];
  for (let at = sizeOf(version) - 7; centres.length < count; at -= step) centres.splice(1, 0, at);
  return centres;
}

function codewords(version) {
  let bits = (16 * version + 128) * version + 64;
  if (version >= 2) {
    const count = Math.floor(version / 7) + 2;
    bits -= (25 * count - 10) * count - 55;
    if (version >= 7) bits -= 36;
  }
  return Math.floor(bits / 8);
}

const dataCodewords = version => codewords(version) - EC_PER_BLOCK[version] * BLOCKS[version];

function multiply(a, b) {
  let product = 0;
  for (let index = 7; index >= 0; index -= 1) {
    product = (product << 1) ^ ((product >>> 7) * 0x11d);
    product ^= ((b >>> index) & 1) * a;
  }
  return product;
}

function divisor(degree) {
  const result = new Uint8Array(degree);
  result[degree - 1] = 1;
  let root = 1;
  for (let round = 0; round < degree; round += 1) {
    for (let index = 0; index < degree; index += 1) {
      result[index] = multiply(result[index], root) ^ (result[index + 1] ?? 0);
    }
    root = multiply(root, 2);
  }
  return result;
}

function remainder(data, by) {
  const result = new Uint8Array(by.length);
  for (const byte of data) {
    const factor = byte ^ result[0];
    result.copyWithin(0, 1);
    result[result.length - 1] = 0;
    by.forEach((coefficient, index) => (result[index] ^= multiply(coefficient, factor)));
  }
  return result;
}

function dataBits(bytes, version) {
  const bits = [];
  const push = (value, length) => {
    for (let index = length - 1; index >= 0; index -= 1) bits.push(bit(value, index));
  };
  push(4, 4);
  push(bytes.length, version < 10 ? 8 : 16);
  for (const byte of bytes) push(byte, 8);
  const capacity = dataCodewords(version) * 8;
  push(0, Math.min(4, capacity - bits.length));
  push(0, (8 - (bits.length % 8)) % 8);
  for (let pad = 0xec; bits.length < capacity; pad ^= 0xec ^ 0x11) push(pad, 8);
  const data = new Uint8Array(capacity / 8);
  bits.forEach((set, index) => (data[index >>> 3] |= Number(set) << (7 - (index & 7))));
  return data;
}

/// Split into blocks, add each block's correction, and interleave.
function withCorrection(data, version) {
  const [count, correction] = [BLOCKS[version], EC_PER_BLOCK[version]];
  const total = codewords(version);
  const shortBlocks = count - (total % count);
  const shortLength = Math.floor(total / count) - correction;
  const by = divisor(correction);
  const blocks = [];
  for (let index = 0, start = 0; index < count; index += 1) {
    const length = shortLength + (index < shortBlocks ? 0 : 1);
    const part = data.subarray(start, start + length);
    start += length;
    blocks.push([part, remainder(part, by)]);
  }
  const result = [];
  for (let index = 0; index <= shortLength; index += 1) {
    for (const [part] of blocks) if (index < part.length) result.push(part[index]);
  }
  for (let index = 0; index < correction; index += 1) {
    for (const [, extra] of blocks) result.push(extra[index]);
  }
  return result;
}

const MASKS = [
  (x, y) => (x + y) % 2 === 0,
  (x, y) => y % 2 === 0,
  (x, y) => x % 3 === 0,
  (x, y) => (x + y) % 3 === 0,
  (x, y) => (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0,
  (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
  (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
  (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0,
];

class Grid {
  constructor(version) {
    this.version = version;
    this.size = sizeOf(version);
    this.dark = Array.from({ length: this.size }, () => new Array(this.size).fill(false));
    this.fixed = Array.from({ length: this.size }, () => new Array(this.size).fill(false));
    this.drawPatterns();
  }

  set(x, y, dark) {
    this.dark[y][x] = dark;
    this.fixed[y][x] = true;
  }

  drawPatterns() {
    const { size, version } = this;
    for (let index = 0; index < size; index += 1) {
      this.set(6, index, index % 2 === 0);
      this.set(index, 6, index % 2 === 0);
    }
    for (const [cx, cy] of [[3, 3], [size - 4, 3], [3, size - 4]]) {
      for (let dy = -4; dy <= 4; dy += 1) {
        for (let dx = -4; dx <= 4; dx += 1) {
          const [x, y] = [cx + dx, cy + dy];
          const ring = Math.max(Math.abs(dx), Math.abs(dy));
          if (x >= 0 && x < size && y >= 0 && y < size) this.set(x, y, ring !== 2 && ring !== 4);
        }
      }
    }
    const centres = alignmentCentres(version);
    const last = centres.length - 1;
    centres.forEach((cy, row) => {
      centres.forEach((cx, column) => {
        const finder = (row === 0 && (column === 0 || column === last)) || (row === last && column === 0);
        if (finder) return;
        for (let dy = -2; dy <= 2; dy += 1) {
          for (let dx = -2; dx <= 2; dx += 1) {
            this.set(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
          }
        }
      });
    });
    this.drawFormat(0);
    if (version < 7) return;
    let rest = version;
    for (let index = 0; index < 12; index += 1) rest = (rest << 1) ^ ((rest >>> 11) * 0x1f25);
    const bits = (version << 12) | rest;
    for (let index = 0; index < 18; index += 1) {
      const [a, b] = [size - 11 + (index % 3), Math.floor(index / 3)];
      this.set(a, b, bit(bits, index));
      this.set(b, a, bit(bits, index));
    }
  }

  drawFormat(mask) {
    const { size } = this;
    const data = (LEVEL_L << 3) | mask;
    let rest = data;
    for (let index = 0; index < 10; index += 1) rest = (rest << 1) ^ ((rest >>> 9) * 0x537);
    const bits = ((data << 10) | rest) ^ 0x5412;
    for (let index = 0; index <= 5; index += 1) this.set(8, index, bit(bits, index));
    this.set(8, 7, bit(bits, 6));
    this.set(8, 8, bit(bits, 7));
    this.set(7, 8, bit(bits, 8));
    for (let index = 9; index < 15; index += 1) this.set(14 - index, 8, bit(bits, index));
    for (let index = 0; index < 8; index += 1) this.set(size - 1 - index, 8, bit(bits, index));
    for (let index = 8; index < 15; index += 1) this.set(8, size - 15 + index, bit(bits, index));
    this.set(8, size - 8, true);
  }

  drawData(data) {
    let index = 0;
    for (let right = this.size - 1; right >= 1; right -= 2) {
      if (right === 6) right = 5;
      for (let step = 0; step < this.size; step += 1) {
        const upward = ((right + 1) & 2) === 0;
        const y = upward ? this.size - 1 - step : step;
        for (const x of [right, right - 1]) {
          if (this.fixed[y][x]) continue;
          this.dark[y][x] = index < data.length * 8 && bit(data[index >>> 3], 7 - (index & 7));
          index += 1;
        }
      }
    }
  }

  mask(index) {
    for (let y = 0; y < this.size; y += 1) {
      for (let x = 0; x < this.size; x += 1) {
        if (!this.fixed[y][x] && MASKS[index](x, y)) this.dark[y][x] = !this.dark[y][x];
      }
    }
  }

  /// How hard the pattern is to read; the lowest of the eight masks is used.
  penalty() {
    const { size, dark } = this;
    let result = 0;
    let total = 0;
    const lines = [...dark, ...dark.map((_, x) => dark.map(row => row[x]))];
    for (const line of lines) {
      const text = line.map(Number).join("");
      for (const run of text.match(/0{5,}|1{5,}/g) ?? []) result += run.length - 2;
      for (const finder of ["10111010000", "00001011101"]) {
        for (let at = text.indexOf(finder); at >= 0; at = text.indexOf(finder, at + 1)) result += 40;
      }
    }
    for (let y = 0; y < size; y += 1) {
      for (let x = 0; x < size; x += 1) {
        total += Number(dark[y][x]);
        if (y && x && [dark[y - 1][x], dark[y][x - 1], dark[y - 1][x - 1]].every(side => side === dark[y][x])) result += 3;
      }
    }
    return result + Math.floor(Math.abs((total * 20) / (size * size) - 10)) * 10;
  }
}

/// The rows of the code, `true` for dark. Throws when the text is too long.
export function qrModules(text) {
  const bytes = new TextEncoder().encode(text);
  let version = 1;
  while (dataCodewords(version) * 8 < 4 + (version < 10 ? 8 : 16) + bytes.length * 8) {
    version += 1;
    if (version > MAX_VERSION) throw new RangeError("The text is too long for a QR code.");
  }
  const grid = new Grid(version);
  grid.drawData(withCorrection(dataBits(bytes, version), version));
  let best = [0, Infinity];
  for (let mask = 0; mask < MASKS.length; mask += 1) {
    grid.mask(mask);
    grid.drawFormat(mask);
    const penalty = grid.penalty();
    if (penalty < best[1]) best = [mask, penalty];
    grid.mask(mask);
  }
  grid.mask(best[0]);
  grid.drawFormat(best[0]);
  return grid.dark;
}

/// The dark squares as one SVG path in a `side` × `side` box, quiet zone
/// included.
export function qrPath(text) {
  const rows = qrModules(text);
  const path = rows
    .flatMap((row, y) =>
      row.map((dark, x) => (dark ? `M${x + QUIET_ZONE} ${y + QUIET_ZONE}h1v1h-1z` : "")),
    )
    .join("");
  return { side: rows.length + QUIET_ZONE * 2, path };
}
