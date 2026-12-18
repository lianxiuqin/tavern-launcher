// Original pixel landscapes. Draw on an integer grid.
function paint(c, night = false) {
  const ctx = c.getContext("2d"),
    W = c.width,
    H = c.height;
  let seed = night ? 781 : 934;
  const rnd = (n) => Math.floor(((seed = (seed * 16807) % 2147483647) / 2147483647) * n);
  function r(x, y, w, h, col) {
    ctx.fillStyle = col;
    ctx.fillRect(Math.floor(x), Math.floor(y), Math.floor(w), Math.floor(h));
  }
  function disk(x, y, a, col) {
    for (let j = -a; j <= a; j++) {
      let i = Math.floor(Math.sqrt(a * a - j * j));
      r(x - i, y + j, i * 2 + 1, 1, col);
    }
  }
  function pine(x, y, h, col, lit) {
    r(x - 1, y - h, Math.max(1, h / 16), h, col);
    for (let j = 2; j < h * 0.92; j++) {
      let z = Math.round(((j / h) * 0.17 + 0.022) * h * (0.66 + ((j % (h / 6)) / (h / 6)) * 0.5));
      let w = z + rnd(1 + h / 26);
      r(x - w, y - h + j, 2 * w + 1, 1, col);
      if (lit && rnd(3) == 0) r(x - w, y - h + j, rnd(w) + 1, 1, lit);
    }
  }
  if (c.id === "hills") {
    let shade = getComputedStyle(c).getPropertyValue("--land").trim();
    for (let x = 0; x < W; x++) {
      let h = (Math.abs(x - W / 2) / W) * 2;
      let y = H - Math.round(Math.pow(h, 4) * (33 + 7 * Math.cos(x / 23) + rnd(4)));
      r(x, y, 1, H - y, shade);
      if (h > 0.48 && rnd(6) == 0) pine(x, y + 3, rnd(24) * h * h + 4, shade);
    }
    return;
  }
  const sky = ctx.createLinearGradient(0, 0, 0, 68);
  (night
    ? ["#172653", "#344f8a", "#568fb0", "#a4d5ce"]
    : ["#e67155", "#ff9960", "#ffcc72", "#fff3ad"]
  ).forEach((col, i) => sky.addColorStop(i / 3, col));
  r(0, 0, W, H, sky);
  let sx = night ? 167 : 78,
    sy = night ? 26 : 42;
  let glow = ctx.createRadialGradient(sx, sy, 7, sx, sy, night ? 40 : 63);
  glow.addColorStop(0, night ? "#aaf4ff61" : "#fff893e9");
  glow.addColorStop(1, "#ffffff00");
  r(0, 0, W, 75, glow);
  if (night) {
    for (let i = 0; i < 115; i++) {
      let x = rnd(W),
        y = rnd(41);
      r(x, y, 1, 1, ["#bddef6", "#688db6", "#e8f4e3"][rnd(3)]);
      if (i % 18 === 0) {
        r(x - 1, y, 3, 1, "#acd5e6");
        r(x, y - 1, 1, 3, "#ecffff");
      }
    }
    disk(sx, sy, 10, "#fff7cf");
    disk(sx + 4, sy - 4, 9, "#3d6695");
  } else disk(sx, sy, 12, "#fffac2");
  for (let i = 0; i < 24; i++) {
    let x = rnd(284) - 28,
      y = 5 + rnd(41);
    if (Math.abs(x - sx) < 26) continue;
    for (let j = 0; j < 7; j++) {
      let k = rnd(7),
        w = 6 + rnd(24);
      r(x + k * 2, y - (j % 4), w, 1 + rnd(2), night ? "#79acc336" : "#ffc17b");
    }
    r(x - 5, y + 1, 36, 1, night ? "#8ad0dc40" : "#ffe795");
  }
  function ridge(points, col, noise, snow) {
    let jitter = 0;
    for (let i = 0; i < points.length - 1; i++) {
      let [x1, y1] = points[i],
        [x2, y2] = points[i + 1];
      for (let x = x1; x < x2; x++) {
        jitter = 0.73 * jitter + (rnd(5) - 2) * noise;
        let y = Math.round(y1 + ((x - x1) * (y2 - y1)) / (x2 - x1) + jitter);
        r(x, y, 1, H - y, col);
        if (snow && y < 49)
          r(
            x,
            y,
            1,
            Math.max(0, Math.floor((49 - y) * 0.57) + rnd(5) - 1),
            y2 > y1 ? "#8abdd1" : "#d5e8e4",
          );
      }
    }
  }
  if (night) {
    ridge(
      [
        [0, 37],
        [34, 49],
        [65, 29],
        [80, 40],
        [100, 19],
        [109, 31],
        [119, 25],
        [150, 53],
        [178, 44],
        [200, 26],
        [223, 45],
        [256, 33],
      ],
      "#48769b",
      0.58,
      true,
    );
    ridge(
      [
        [0, 40],
        [57, 57],
        [85, 40],
        [94, 48],
        [117, 42],
        [155, 60],
        [200, 46],
        [224, 32],
        [256, 50],
      ],
      "#32547a",
      0.6,
    );
  } else {
    ridge(
      [
        [0, 38],
        [40, 48],
        [52, 42],
        [82, 61],
        [115, 42],
        [129, 46],
        [158, 25],
        [226, 48],
        [256, 24],
      ],
      "#dc7850",
      0.63,
    );
    ridge(
      [
        [0, 46],
        [28, 44],
        [64, 65],
        [85, 60],
        [101, 55],
        [114, 57],
        [143, 44],
        [200, 60],
        [256, 29],
      ],
      "#a1534a",
      0.45,
    );
    for (let x = 18; x < 140; x += 4) {
      let y = 59 + Math.round(Math.sin(x / 12) * 4) + rnd(4),
        h = rnd(8) + 2;
      r(x, y, 6, 10, "#934350");
      r(x + 1, y + 1, 1, 2, "#ffb969");
      if (h > 7) {
        r(x, y - h, 4, h, "#994454");
        for (let j = 0; j < 7; j++) r(x + 2 - j / 2, y - h - 7 + j, j * 0.86 + 1, 1, "#994454");
      }
    }
    for (let [x, y] of [
      [53, 32],
      [44, 36],
      [60, 26],
      [97, 29],
      [103, 26],
    ]) {
      r(x, y, 1, 1, "#823847");
      r(x - 2, y - 1, 2, 1, "#823847");
      r(x + 1, y - 1, 2, 1, "#823847");
    }
  }
  let mid = night ? "#22425e" : "#693749",
    dark = night ? "#112841" : "#402539",
    deep = night ? "#091b32" : "#291d30";
  for (let x = 0; x < W; x++) {
    let y = 68 - Math.round(Math.abs(x - (night ? 150 : 73)) * 0.115 + 3 * Math.sin(x / 17));
    r(x, y, 1, 74 - y, mid);
    if (rnd(2)) pine(x, y + 2, 4 + rnd(9), mid);
  }
  r(0, 71, W, 25, night ? "#37668b" : "#df7a4a");
  for (let i = 0; i < 450; i++) {
    let y = 71 + rnd(25),
      x = rnd(256);
    r(
      x,
      y,
      1 + rnd(12),
      1,
      (night ? ["#2a5078", "#497f9e", "#285278"] : ["#9e4446", "#ed9458", "#ffb864"])[rnd(3)],
    );
    r(sx + rnd(18) - 11, y, rnd(7), 1, night ? "#98c9d8" : "#ffe192");
  }
  function bank(a, b, y, col) {
    for (let x = a; x < b; x++) r(x, y + Math.sin(x / 10) * 1.6 + rnd(3), 1, Math.max(1, 76 - y), col);
  }
  if (night) {
    bank(0, 118, 69, dark);
    bank(204, 256, 69, dark);
    for (let x = 0; x < 104; x += 4) pine(x, 72, rnd(34) + 14, dark, "#204760");
    for (let x = 198; x < 256; x += 6) pine(x, 77, 18 + rnd(34), dark, "#21485b");
  } else {
    bank(109, 256, 73, dark);
    bank(0, 42, 76, dark);
    for (let x = 113; x < 256; x += 5) pine(x, 77, 16 + rnd(33), dark);
  }
  function house(X, Y, s) {
    function b(x, y, w, h, col) {
      r(
        X + Math.round(x * s),
        Y + Math.round(y * s),
        Math.max(1, Math.ceil(w * s)),
        Math.max(1, Math.ceil(h * s)),
        col,
      );
    }
    let wood = night ? "#272139" : "#492233",
      light = night ? "#955341" : "#e8974e",
      wall = night ? "#51344a" : "#ae5040";
    let roof = night ? "#17233b" : "#672837",
      tile = night ? "#294765" : "#b7432e";
    for (let j = 0; j < 21; j++)
      b(40 + Math.sin(j * 0.42) * 3 + j * 0.58, -j, 5 + rnd(6), 2, night ? "#add3eb22" : "#fff5cd38");
    b(39, 0, 7, 23, wood);
    b(40, 2, 2, 20, wall);
    b(38, 0, 9, 3, roof);
    b(-1, 30, 78, 42, wood);
    b(2, 35, 43, 33, light);
    b(47, 35, 27, 34, wall);
    for (let i = 0; i < 30; i++) b(2 + rnd(70), 37 + rnd(29), 2 + rnd(4), 1, wall);
    for (let y = 0; y < 28; y++) {
      let left = 21 - y * 0.95;
      b(left, 5 + y, 38 + y * 1.64, 1, roof);
      b(left + 1, 5 + y, 37 + y * 1.64, 1, tile);
      for (let j = 0; j < 15; j++)
        b(
          left + 1 + rnd(34 + y * 1.62),
          6 + y,
          rnd(6) + 1,
          1,
          y % 4 === 0 ? roof : night ? "#345676" : "#953229",
        );
      if (y % 5 === 0) b(25 + y * 0.68, 5 + y, 24, 1, night ? "#38617a" : "#ef7033");
    }
    b(0, 32, 82, 4, wood);
    b(0, 32, 82, 1, roof);
    for (let y = 0; y < 32; y++) {
      let w = y * 0.82;
      b(21 - w, 2 + y, w * 2 + 1, 1, wood);
      if (w > 5) b(21 - w + 5, 2 + y, w * 2 - 9, 1, light);
      b(20 - w, 2 + y, 3, 1, night ? "#486985" : "#f68136");
      b(22 + w, 2 + y, 3, 1, tile);
    }
    b(20, 10, 3, 25, wood);
    b(0, 34, 46, 3, wood);
    b(1, 48, 75, 3, wood);
    for (let x of [3, 20, 40, 47, 63, 73]) b(x, 35, 2, 35, wood);
    function windowPane(x, y, w, h) {
      b(x - 2, y - 2, w + 4, h + 4, wood);
      b(x, y, w, h, "#ff9b27");
      b(x, y + 3, w, h - 3, "#ffdc62");
      b(x + 1, y + 4, 2, h - 4, "#fff392");
      b(x + w / 2, y, 1, h, wood);
      b(x, y + h / 2, w, 1, wood);
      b(x - 3, y + h + 1, w + 6, 1, roof);
    }
    windowPane(17, 21, 9, 9);
    windowPane(9, 39, 7, 7);
    windowPane(28, 39, 7, 7);
    windowPane(52, 39, 7, 7);
    windowPane(9, 55, 7, 10);
    windowPane(52, 55, 7, 10);
    windowPane(66, 55, 4, 10);
    b(23, 51, 14, 20, wood);
    b(25, 53, 10, 17, wall);
    b(26, 54, 8, 7, "#ffbd42");
    b(29, 53, 2, 9, wood);
    b(32, 64, 1, 1, "#ffda56");
    for (let j = 0; j < 3; j++) b(22 - j * 2, 69 + j * 2, 16 + j * 4, 2, j % 2 ? wood : wall);
    b(-15, 36, 22, 2, wood);
    b(-12, 38, 1, 5, wood);
    b(-5, 38, 1, 5, wood);
    b(-15, 41, 14, 13, wood);
    b(-14, 42, 12, 11, "#cc7333");
    b(-13, 43, 10, 9, roof);
    b(-11, 45, 5, 5, "#ffbc36");
    b(-11, 44, 5, 2, "#fff7d5");
    b(-6, 46, 2, 3, "#ffd24a");
    for (let x of [1, 40, 47, 73]) {
      b(x, 51, 2, 5, wood);
      b(x - 1, 55, 4, 6, wood);
      b(x, 56, 2, 4, "#ffdf54");
      let g = ctx.createRadialGradient(X + x * s, Y + 57 * s, 0, X + x * s, Y + 57 * s, 8 * s);
      g.addColorStop(0, "#ffbe37ad");
      g.addColorStop(1, "#ff8b2100");
      b(x - 8, 49, 16, 16, g);
    }
  }
  if (night) {
    house(53, 25, 0.66);
    for (let i = 0; i < 65; i++)
      r(55 + rnd(39), 75 + rnd(15), rnd(6), 1, ["#c88844", "#74495a", "#c36730"][rnd(3)]);
    for (let j = 0; j < 5; j++) r(18, 71 + j, 97 - j * 7, 1, dark);
    for (let j = 0; j < 4; j++) r(204 + j * 6, 71 + j, 52, 1, dark);
    for (let j = 0; j < 11; j++) r(0, 85 + j, 38 + j * 3, 1, deep);
  } else {
    house(148, 7, 1);
    bank(102, 256, 82, deep);
    bank(0, 60, 86, deep);
    for (let j = 0; j < 13; j++) r(109 + j, 72 + j, 152, 1, dark);
    for (let j = 0; j < 12; j++) r(0, 76 + j, 42 + j * 2, 1, dark);
    for (let j = 0; j < 12; j++) r(121 - j, 84 + j, 147, 1, deep);
    for (let j = 0; j < 16; j++)
      r(173 - j * 0.65, 81 + j, 18 + j * 0.9, 1, j % 3 ? "#ac4c3b" : "#df7245");
  }
  if (!night) {
    for (let x = 112; x < 166; x += 10) {
      r(x, 77, 3, 11, deep);
      r(x, 76, 3, 1, "#ae5137");
    }
    for (let y of [79, 83]) {
      r(110, y, 55, 2, deep);
      r(110, y - 1, 55, 1, "#984637");
    }
  }
  for (let [x, h] of night
    ? [
        [2, 68],
        [21, 51],
        [204, 47],
        [223, 82],
        [241, 65],
        [251, 92],
      ]
    : [
        [4, 79],
        [21, 52],
        [33, 36],
        [244, 63],
        [255, 83],
      ]) {
    pine(x, 94, h, deep, night ? "#173447" : "#452439");
  }
  for (let x = 0; x < 256; x++) {
    let limit = night ? 142 : 177,
      d = Math.abs(x - limit);
    if (d < 20 || (night && d < 55)) continue;
    let y = 98 - Math.min(d * 0.1, 12) + rnd(4);
    for (let j = 0; j < 4; j++) {
      let a = rnd(5) + 1;
      disk(x, y + j * 2, a, j == 0 ? mid : deep);
    }
    if (!rnd(2)) r(x, y - rnd(9), 1, 10, deep);
    if (rnd(3) === 0) r(x, y - rnd(6), rnd(2) + 1, 1, night ? "#7ec1c0" : "#ffb92c");
  }
}

// Pure-JS ISO/IEC 18004 QR Code SVG encoder (Versions 1..20, ECC Level L, Byte mode).
const qrSvg = (() => {
  // Per-version ECC-L table: [totalCodewords, ecPerBlock, group1Blocks, group1Data, group2Blocks, group2Data]
  const V_SPEC = [
    null,
    [26, 7, 1, 19, 0, 0],
    [44, 10, 1, 34, 0, 0],
    [70, 15, 1, 55, 0, 0],
    [100, 20, 1, 80, 0, 0],
    [134, 26, 1, 108, 0, 0],
    [172, 18, 2, 68, 0, 0],
    [196, 20, 2, 78, 0, 0],
    [242, 24, 2, 97, 0, 0],
    [292, 30, 2, 116, 0, 0],
    [346, 18, 2, 68, 2, 69],
    [404, 20, 4, 81, 0, 0],
    [466, 24, 2, 92, 2, 93],
    [532, 26, 4, 107, 0, 0],
    [581, 30, 3, 115, 1, 116],
    [655, 22, 5, 87, 1, 88],
    [733, 24, 5, 98, 1, 99],
    [815, 28, 1, 107, 5, 108],
    [901, 30, 5, 120, 1, 121],
    [991, 28, 3, 113, 4, 114],
    [1085, 28, 3, 107, 5, 108],
  ];
  const ALIGN = [
    [],
    [],
    [6, 18],
    [6, 22],
    [6, 26],
    [6, 30],
    [6, 34],
    [6, 22, 38],
    [6, 24, 42],
    [6, 26, 46],
    [6, 28, 50],
    [6, 30, 54],
    [6, 32, 58],
    [6, 34, 62],
    [6, 26, 46, 66],
    [6, 26, 48, 70],
    [6, 26, 50, 74],
    [6, 30, 54, 78],
    [6, 30, 56, 82],
    [6, 30, 58, 86],
    [6, 34, 62, 90],
  ];
  const gfMul = (a, b) => {
    let r = 0;
    for (let i = 0; i < 8; i++) {
      if (b & 1) r ^= a;
      const hi = a & 0x80;
      a = (a << 1) & 0xff;
      if (hi) a ^= 0x1d;
      b >>= 1;
    }
    return r;
  };
  const rsPoly = (deg) => {
    let p = [1];
    let root = 1;
    for (let i = 0; i < deg; i++) {
      const next = new Array(p.length + 1).fill(0);
      for (let j = 0; j < p.length; j++) {
        next[j] ^= p[j];
        next[j + 1] ^= gfMul(p[j], root);
      }
      p = next;
      root = gfMul(root, 2);
    }
    return p;
  };
  const rsRemainder = (data, deg) => {
    const gen = rsPoly(deg);
    const rem = new Uint8Array(deg);
    for (let i = 0; i < data.length; i++) {
      const factor = data[i] ^ rem[0];
      rem.copyWithin(0, 1);
      rem[deg - 1] = 0;
      for (let j = 0; j < deg; j++) rem[j] ^= gfMul(gen[j + 1], factor);
    }
    return rem;
  };
  const encodeMatrix = (text) => {
    const bytes = new TextEncoder().encode(text);
    let ver = 0;
    for (let v = 1; v < V_SPEC.length; v++) {
      const s = V_SPEC[v];
      const dataCap = s[2] * s[3] + s[4] * s[5];
      const countBits = v < 10 ? 8 : 16;
      if (4 + countBits + bytes.length * 8 <= dataCap * 8) {
        ver = v;
        break;
      }
    }
    if (!ver) throw Error("配对信息过长，无法生成二维码");
    const spec = V_SPEC[ver];
    const dataCap = spec[2] * spec[3] + spec[4] * spec[5];
    const bits = [];
    const pushBits = (val, n) => {
      for (let i = n - 1; i >= 0; i--) bits.push((val >> i) & 1);
    };
    pushBits(0b0100, 4); // Byte mode
    pushBits(bytes.length, ver < 10 ? 8 : 16);
    for (const b of bytes) pushBits(b, 8);
    const maxBits = dataCap * 8;
    pushBits(0, Math.min(4, maxBits - bits.length));
    while (bits.length % 8) bits.push(0);
    const data = [];
    for (let i = 0; i < bits.length; i += 8) {
      let b = 0;
      for (let j = 0; j < 8; j++) b = (b << 1) | bits[i + j];
      data.push(b);
    }
    for (let pad = 0; data.length < dataCap; pad++) data.push(pad % 2 === 0 ? 0xec : 0x11);

    const blocks = [];
    const ecs = [];
    let off = 0;
    for (let g = 0; g < 2; g++) {
      const cnt = spec[2 + g * 2],
        len = spec[3 + g * 2];
      for (let i = 0; i < cnt; i++) {
        const blk = data.slice(off, off + len);
        off += len;
        blocks.push(blk);
        ecs.push(rsRemainder(blk, spec[1]));
      }
    }
    const codewords = [];
    const maxLen = Math.max(spec[3], spec[5]);
    for (let i = 0; i < maxLen; i++) for (const b of blocks) if (i < b.length) codewords.push(b[i]);
    for (let i = 0; i < spec[1]; i++) for (const e of ecs) codewords.push(e[i]);

    const size = ver * 4 + 17;
    const mod = Array.from({ length: size }, () => new Uint8Array(size));
    const isFn = Array.from({ length: size }, () => new Uint8Array(size));
    const setFn = (x, y, v) => {
      if (x >= 0 && y >= 0 && x < size && y < size) {
        mod[y][x] = v ? 1 : 0;
        isFn[y][x] = 1;
      }
    };
    const finder = (cx, cy) => {
      for (let dy = -4; dy <= 4; dy++)
        for (let dx = -4; dx <= 4; dx++) {
          const d = Math.max(Math.abs(dx), Math.abs(dy));
          setFn(cx + dx, cy + dy, d !== 2 && d !== 4);
        }
    };
    finder(3, 3);
    finder(size - 4, 3);
    finder(3, size - 4);
    for (let i = 0; i < size; i++) {
      if (!isFn[6][i]) setFn(i, 6, i % 2 === 0);
      if (!isFn[i][6]) setFn(6, i, i % 2 === 0);
    }
    const pos = ALIGN[ver];
    for (const cy of pos)
      for (const cx of pos) {
        if ((cx === 6 && cy === 6) || (cx === 6 && cy === size - 7) || (cx === size - 7 && cy === 6))
          continue;
        for (let dy = -2; dy <= 2; dy++)
          for (let dx = -2; dx <= 2; dx++)
            setFn(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
      }
    // Reserve format & dark module
    for (let i = 0; i <= 8; i++) {
      if (i !== 6) {
        isFn[8][i] = 1;
        isFn[i][8] = 1;
      }
      if (i < 8) {
        isFn[8][size - 1 - i] = 1;
        isFn[size - 1 - i][8] = 1;
      }
    }
    setFn(8, size - 8, 1);
    if (ver >= 7) {
      let rem = ver;
      for (let i = 0; i < 12; i++) rem = (rem << 1) ^ ((rem >> 11) * 0x1f25);
      const vbits = (ver << 12) | rem;
      for (let i = 0; i < 18; i++) {
        const b = (vbits >> i) & 1;
        const a = size - 11 + (i % 3),
          c = Math.floor(i / 3);
        setFn(a, c, b);
        setFn(c, a, b);
      }
    }

    // Place data bits zig-zag
    let bi = 0;
    for (let right = size - 1; right >= 1; right -= 2) {
      if (right === 6) right = 5;
      for (let vert = 0; vert < size; vert++) {
        const y = ((right + 1) & 2) === 0 ? size - 1 - vert : vert;
        for (let j = 0; j < 2; j++) {
          const x = right - j;
          if (!isFn[y][x]) {
            const bit = bi < codewords.length * 8 ? (codewords[bi >> 3] >> (7 - (bi & 7))) & 1 : 0;
            mod[y][x] = bit;
            bi++;
          }
        }
      }
    }

    const maskFns = [
      (x, y) => (x + y) % 2 === 0,
      (x, y) => y % 2 === 0,
      (x, y) => x % 3 === 0,
      (x, y) => (x + y) % 3 === 0,
      (x, y) => (Math.floor(y / 2) + Math.floor(x / 3)) % 2 === 0,
      (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
      (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
      (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0,
    ];
    const applyFormat = (grid, m) => {
      const fdata = (0b01 << 3) | m; // ECC L = 01
      let rem = fdata;
      for (let i = 0; i < 10; i++) rem = (rem << 1) ^ ((rem >> 9) * 0x537);
      const fbits = ((fdata << 10) | rem) ^ 0x5412;
      for (let i = 0; i <= 5; i++) grid[8][i] = (fbits >> (14 - i)) & 1;
      grid[8][7] = (fbits >> 8) & 1;
      grid[8][8] = (fbits >> 7) & 1;
      grid[7][8] = (fbits >> 6) & 1;
      for (let i = 9; i < 15; i++) grid[14 - i][8] = (fbits >> (14 - i)) & 1;
      for (let i = 0; i < 8; i++) grid[8][size - 1 - i] = (fbits >> i) & 1;
      for (let i = 0; i < 7; i++) grid[size - 1 - i][8] = (fbits >> (14 - i)) & 1;
    };
    const penalty = (g) => {
      let score = 0;
      for (let y = 0; y < size; y++) {
        let run = 1;
        for (let x = 1; x < size; x++) {
          if (g[y][x] === g[y][x - 1]) {
            run++;
            if (run === 5) score += 3;
            else if (run > 5) score += 1;
          } else run = 1;
        }
      }
      for (let x = 0; x < size; x++) {
        let run = 1;
        for (let y = 1; y < size; y++) {
          if (g[y][x] === g[y - 1][x]) {
            run++;
            if (run === 5) score += 3;
            else if (run > 5) score += 1;
          } else run = 1;
        }
      }
      for (let y = 0; y < size - 1; y++)
        for (let x = 0; x < size - 1; x++)
          if (g[y][x] === g[y][x + 1] && g[y][x] === g[y + 1][x] && g[y][x] === g[y + 1][x + 1])
            score += 3;
      return score;
    };

    let bestGrid = null,
      bestScore = Infinity;
    for (let m = 0; m < 8; m++) {
      const g = mod.map((row) => row.slice());
      const fn = maskFns[m];
      for (let y = 0; y < size; y++)
        for (let x = 0; x < size; x++) if (!isFn[y][x] && fn(x, y)) g[y][x] ^= 1;
      applyFormat(g, m);
      const sc = penalty(g);
      if (sc < bestScore) {
        bestScore = sc;
        bestGrid = g;
      }
    }
    return { size, grid: bestGrid };
  };

  return (text) => {
    const { size, grid } = encodeMatrix(text);
    const pad = 4;
    const dim = size + pad * 2;
    let d = "";
    for (let y = 0; y < size; y++)
      for (let x = 0; x < size; x++) if (grid[y][x]) d += "M" + (x + pad) + " " + (y + pad) + "h1v1h-1z";
    return (
      '<svg class="qr-svg" viewBox="0 0 ' +
      dim +
      " " +
      dim +
      '" shape-rendering="crispEdges" role="img" aria-label="配对二维码"><rect width="' +
      dim +
      '" height="' +
      dim +
      '" fill="#ffffff"/><path fill="#111111" d="' +
      d +
      '"/></svg>'
    );
  };
})();
