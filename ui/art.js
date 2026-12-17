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
