// Canvas frames ported from the launcher animation reference.
const title = 'Light Craft Launcher';
const family = 'Minecraft Ten Wordmark';
const font = `45px "${family}"`;
const fallback = 'bold 31px monospace';
const inkHeight = 31.5;
const maxWidth = 474;
const wordmarkTop = 146;
const wordmarkTravel = 12;
const shadowOffset = 2;

let wordmarkFont;

async function registerFont(fontBytes) {
  try {
    const face = await new FontFace(family, Uint8Array.from(fontBytes).buffer).load();
    document.fonts.add(face);
    wordmarkFont = font;
  } catch {
    wordmarkFont = fallback;
  }
}

function measureWordmark(context) {
  if (!wordmarkFont) return null;

  context.save();
  context.font = wordmarkFont;
  context.textBaseline = 'alphabetic';
  const { actualBoundingBoxAscent, actualBoundingBoxDescent } = context.measureText(title);
  context.restore();

  const startBaseline = wordmarkTop + (actualBoundingBoxAscent || inkHeight);
  const finalBottom = startBaseline + wordmarkTravel + (actualBoundingBoxDescent || 0) + shadowOffset;
  return { startBaseline, finalBottom };
}

function drawWordmark(context, reveal, startBaseline) {
  const baseline = startBaseline + wordmarkTravel * reveal;

  context.save();
  context.font = wordmarkFont;
  context.textAlign = 'center';
  context.textBaseline = 'alphabetic';
  context.globalAlpha *= reveal;
  context.fillStyle = '#858674';
  context.fillText(title, shadowOffset, baseline + shadowOffset, maxWidth);
  context.fillStyle = '#f5f4e9';
  context.fillText(title, 0, baseline, maxWidth);
  context.restore();
}

const risePeak = 110;
const riseRebound = 205;
const extensionStart = 310;
const extensionPeak = extensionStart + 360;
const glyphDrawDuration = 660;
const settleTime = extensionPeak + glyphDrawDuration;
const spreadLegDuration = 300;
const spreadTurn = settleTime + spreadLegDuration;
const squareTime = spreadTurn + 0.52 * spreadLegDuration;
const morphStart = spreadTurn + spreadLegDuration;
const morphEnd = morphStart + 700;
const wordmarkEnd = morphEnd + 620;

const fullIntroDuration = 3500;
const revealDuration = 640;
const simpleIntroDuration = 2200 - revealDuration;
const simpleWordmarkStart = simpleIntroDuration - (wordmarkEnd - morphEnd);

const goldenRatio = 1.618;
const thickness = 48;
const halfStroke = thickness / 2;
const wordWidth = 440;
const wordTop = -wordWidth / (2 * goldenRatio);
const wordBottom = -wordTop;
const centerStart = 80;
const rightStart = 194;
const extensionTip = wordWidth - halfStroke;
const extensionOffset = 18;
const ink = '#f5f4e9';
const letterWidth = 130;
const centerWidth = 148;
const centerX = -centerWidth / 2;
const letterSpread = 110;
const inwardOvershoot = letterSpread / 2;
const returnEndSlope = 0.4;
const glyphBevel = 16;
const pixel = 42;
const eyeSource = (wordWidth - letterWidth) / 2 - inwardOvershoot;
const eyeTarget = 2 * pixel;
const hexagonHalfWidth = 76;
const hexagonHalfHeight = 88;
const eyeExitHeight = hexagonHalfHeight + pixel + 4;
const eyeMeet = morphStart + 160;
const eyeExit = eyeMeet + 150;
const eyeSplitStart = eyeMeet + 48;
const eyeSplitEnd = eyeExit + 100;
const eyeArrival = morphStart + 640;
const returnSpeed = (letterSpread + inwardOvershoot) * returnEndSlope / spreadLegDuration;
const eyeStartSlope = returnSpeed * (eyeMeet - morphStart) / eyeSource;
const mouthCenter = 72;

function progress(time, start, end) {
  return Math.max(0, Math.min(1, (time - start) / (end - start)));
}

function mix(from, to, amount) {
  return from + (to - from) * amount;
}

function easeOut(amount) {
  return amount * (1.75 - 0.75 * amount);
}

function smoothStep(amount) {
  return amount * amount * (3 - 2 * amount);
}

function verticalReach(time) {
  const overshoot = 1.12;
  const rebound = 0.95;

  if (time < risePeak) {
    const remaining = 1 - progress(time, 0, risePeak);
    return overshoot * (1 - remaining ** 2);
  }
  if (time < riseRebound) {
    return mix(overshoot, rebound, smoothStep(progress(time, risePeak, riseRebound)));
  }
  return mix(rebound, 1, easeOut(progress(time, riseRebound, extensionStart)));
}

function spring(amount) {
  const remaining = 1 - amount;
  return 1 - remaining ** 4 * Math.cos(amount * 7.2);
}

function spreadAt(time) {
  if (time <= spreadTurn) {
    const remaining = 1 - progress(time, settleTime, spreadTurn);
    return letterSpread * (1 - remaining ** 2);
  }
  const back = progress(time, spreadTurn, morphStart);
  const easedBack = smoothStep(back) - returnEndSlope * back ** 2 * (1 - back);
  return mix(letterSpread, -inwardOvershoot, easedBack);
}

function beveledOutline(points, bevel) {
  const path = new Path2D();
  for (let i = 0; i < points.length; i += 1) {
    const [x, y, chamfer] = points[i];
    if (!chamfer || bevel <= 0) {
      path.lineTo(x, y);
      continue;
    }

    const [prevX, prevY] = points[(i + points.length - 1) % points.length];
    const [nextX, nextY] = points[(i + 1) % points.length];
    const inX = x - prevX;
    const inY = y - prevY;
    const outX = nextX - x;
    const outY = nextY - y;
    const incoming = Math.hypot(inX, inY);
    const outgoing = Math.hypot(outX, outY);
    const amount = Math.min(bevel, incoming / 2, outgoing / 2);
    path.lineTo(x - inX / incoming * amount, y - inY / incoming * amount);
    path.lineTo(x + outX / outgoing * amount, y + outY / outgoing * amount);
  }
  path.closePath();
  return path;
}

function lOutline(x, width, top, bottom, bevel) {
  return beveledOutline([
    [x, top], [x + thickness, top], [x + thickness, bottom - thickness],
    [x + width, bottom - thickness], [x + width, bottom], [x, bottom, true],
  ], bevel);
}

function sideOutline(direction, chevron, square) {
  const halfWidth = letterWidth / 2;
  const stem = -halfWidth + thickness;
  const heel = wordBottom - thickness;
  // Match slices of the L to the 45-degree edges of the reference chevron.
  const rows = [
    [wordTop, stem, -85, 26, 26],
    [-85, stem, -52, -7, 59],
    [0, stem, 0, -59, 7],
    [heel, stem, 52, -7, 59],
    [heel, halfWidth, 52, -7, 59],
    [wordBottom, halfWidth, 85, 26, 26],
  ];
  const left = [];
  const right = [];
  for (const [lY, lRight, chevronY, chevronLeft, chevronRight] of rows) {
    const y = mix(mix(lY, chevronY, chevron), chevronY * pixel / 85, square);
    const targetLeft = direction < 0 ? chevronLeft : -chevronRight;
    const targetRight = direction < 0 ? chevronRight : -chevronLeft;
    left.push([mix(mix(-halfWidth, targetLeft, chevron), -pixel, square), y]);
    right.push([mix(mix(lRight, targetRight, chevron), pixel, square), y]);
  }
  left[left.length - 1].push(true);
  return beveledOutline([...right, ...left.reverse()], glyphBevel * (1 - chevron) * (1 - square));
}

function drawStroke(context, path, outline, painted, length) {
  if (painted >= length) {
    context.fill(outline);
    return;
  }
  context.save();
  context.clip(outline);
  context.setLineDash([painted, length]);
  context.stroke(path);
  context.restore();
}

function traceC(context, x, width, amount, topEdge, bottomEdge, bevel) {
  const spineX = x + halfStroke;
  const bottom = bottomEdge - halfStroke;
  const top = topEdge + halfStroke;
  const right = x + width;
  const inside = x + thickness;
  const arm = width - halfStroke;
  const length = 2 * arm + bottom - top;

  const path = new Path2D();
  path.moveTo(right, bottom);
  path.lineTo(spineX, bottom);
  path.lineTo(spineX, top);
  path.lineTo(right, top);
  const outline = beveledOutline([
    [x, topEdge, true], [right, topEdge], [right, topEdge + thickness],
    [inside, topEdge + thickness], [inside, bottomEdge - thickness],
    [right, bottomEdge - thickness], [right, bottomEdge], [x, bottomEdge, true],
  ], bevel);

  drawStroke(context, path, outline, mix(arm + halfStroke, length, amount), length);
}

function traceL(context, x, width, amount, top, bottomEdge, bevel) {
  const spineX = x + halfStroke;
  const bottom = bottomEdge - halfStroke;
  const foot = width - halfStroke;
  const length = foot + bottom - top;

  const path = new Path2D();
  path.moveTo(x + width, bottom);
  path.lineTo(spineX, bottom);
  path.lineTo(spineX, top);

  drawStroke(context, path, lOutline(x, width, top, bottomEdge, bevel), mix(foot + halfStroke, length, amount), length);
}

function drawSpread(context, time) {
  const shapeIn = smoothStep(progress(time, settleTime, settleTime + 0.72 * spreadLegDuration));
  const square = smoothStep(progress(time, spreadTurn, squareTime));
  const center = (wordWidth - letterWidth) / 2 + spreadAt(time);

  for (const direction of [-1, 1]) {
    context.save();
    context.translate(direction * center, 0);
    context.fill(sideOutline(direction, shapeIn, square));
    context.restore();
  }

  const hexagon = smoothStep(progress(time, settleTime + 0.44 * spreadLegDuration, spreadTurn));
  drawCenter(context, hexagon, 0, 0);
}

function drawCenter(context, hexagon, mouth, drop, opening = 0) {
  const left = centerX;
  const right = left + centerWidth;
  const inside = left + thickness;
  const upperNotch = wordTop + thickness;
  const lowerNotch = wordBottom - thickness;
  // Follow the three outlines in screen coordinates so the C closes without turning.
  const points = [
    [left, pixel, -hexagonHalfWidth, 44, -2 * pixel, 3 * pixel],
    [left, -pixel, -hexagonHalfWidth, -44, -2 * pixel, 0],
    [left, -pixel, -38, -66, -pixel, 0],
    [left, wordTop, 0, -hexagonHalfHeight, -pixel, -pixel, true],
    [right, wordTop, 0, -hexagonHalfHeight, pixel, -pixel],
    [right, upperNotch, 38, -66, pixel, 0],
    [inside, upperNotch, hexagonHalfWidth, -44, 2 * pixel, 0],
    [inside, lowerNotch, hexagonHalfWidth, 44, 2 * pixel, 3 * pixel],
    [right, lowerNotch, 38, 66, pixel, 3 * pixel],
    [right, wordBottom, 0, hexagonHalfHeight, pixel, 2 * pixel],
    [left, wordBottom, 0, hexagonHalfHeight, -pixel, 2 * pixel, true],
    [left, pixel, -38, 66, -pixel, 3 * pixel],
  ];
  const outline = beveledOutline(points.map(([cX, cY, hexX, hexY, mouthX, mouthY, chamfer]) => [
    mix(mix(cX, hexX, hexagon), mouthX, mouth),
    mix(mix(cY, hexY, hexagon), mouthY - mouthCenter, mouth),
    chamfer,
  ]), glyphBevel * (1 - hexagon));

  context.save();
  context.translate(0, mouthCenter * drop);
  context.fill(outline);
  if (opening > 0) {
    context.globalCompositeOperation = 'destination-out';
    context.globalAlpha = opening;
    context.fill(outline);
  }
  context.restore();
}

function drawCreeperEyes(context, time) {
  const approach = progress(time, morphStart, eyeMeet);
  const inward = smoothStep(approach) + eyeStartSlope * approach * (1 - approach) ** 2;
  const split = smoothStep(progress(time, eyeSplitStart, eyeSplitEnd));
  const lift = smoothStep(progress(time, eyeMeet, eyeExit));
  const landing = smoothStep(progress(time, eyeExit, eyeArrival));
  const x = eyeSource * (1 - inward) - eyeTarget * split;
  const y = -eyeExitHeight * lift + (eyeExitHeight - eyeTarget) * landing;
  for (const direction of [-1, 1]) {
    context.fillRect(direction * x - pixel, y - pixel, 2 * pixel, 2 * pixel);
  }
}

function drawSimpleMark(context, time, density) {
  const arrival = 1 - (1 - progress(time, 0, 380)) ** 3;
  const turn = smoothStep(progress(time, 560, simpleWordmarkStart));
  const transition = smoothStep(progress(turn, .28, .72));
  const blur = Math.sin(turn * Math.PI);
  const scale = mix(.55, 1, arrival) * (1 - .22 * blur);

  context.scale(scale, scale);
  context.rotate(Math.PI * 2 * turn);
  if (blur > .01) context.filter = `blur(${5 * density * blur}px)`;

  if (transition < 1) {
    context.globalAlpha = arrival * (1 - transition);
    drawSpread(context, settleTime);
  }
  if (transition > 0) {
    context.globalAlpha = arrival * transition;
    drawCenter(context, 1, 1, 1);
    drawCreeperEyes(context, morphEnd);
  }
}

function drawFrame(canvas, context, time, density, animation, exit = null) {
  const { width, height } = canvas;
  if (!width || !height) return;

  const introWidth = Math.min(width, 600 * density);
  const introHeight = Math.min(height, 350 * density);
  const restingScale = Math.min(introWidth / 770, introHeight / 456);
  context.setTransform(1, 0, 0, 1, 0, 0);
  context.clearRect(0, 0, width, height);
  context.setLineDash([]);
  context.globalAlpha = 1;
  if (animation === 'simple') {
    if (time < simpleWordmarkStart) {
      context.save();
      context.translate(width / 2, height / 2);
      context.scale(restingScale, restingScale);
      context.fillStyle = ink;
      drawSimpleMark(context, time, density);
      context.restore();
      return;
    }
    time += morphEnd - simpleWordmarkStart;
  }

  const fittedScale = Math.min(restingScale, introWidth / (2 * (extensionTip + extensionOffset + 22)));
  const drawn = easeOut(progress(time, extensionStart, extensionPeak));
  const recoilTime = time - extensionPeak;
  const recoil = easeOut(progress(recoilTime, 0, 300));
  let scale = mix(restingScale, fittedScale, drawn * (1 - recoil));
  const slide = spring(progress(recoilTime, 0, glyphDrawDuration - 100));
  const morph = progress(time, morphStart, morphEnd);
  const wordmark = time > morphEnd ? measureWordmark(context) : null;
  const reveal = 1 - (1 - progress(time, morphEnd, wordmarkEnd)) ** 3;
  const compositionCenter = wordmark ? (-eyeTarget - pixel + wordmark.finalBottom) / 2 * reveal : 0;
  let centerY = height / 2;
  let opening = 0;
  let markOpacity = 1;
  if (exit !== null) {
    context.fillStyle = '#111210';
    context.fillRect(0, 0, width, height);
    const zoom = smoothStep(exit);
    const mouthFocus = pixel / 2 - compositionCenter;
    const coverScale = Math.max(width / (2 * pixel), height / (3 * pixel)) * 1.12;
    const expandedScale = scale * (coverScale / scale) ** zoom;
    centerY += mouthFocus * (scale * (1 - zoom) - expandedScale);
    scale = expandedScale;
    opening = smoothStep(progress(exit, .03, .58));
    markOpacity = 1 - smoothStep(progress(exit, 0, .21));
  }
  context.translate(width / 2, centerY);
  context.scale(scale, scale);
  context.fillStyle = ink;

  if (morph > 0) {
    context.translate(0, -compositionCenter);
    const change = progress(time, eyeExit, morphEnd);
    const mouth = smoothStep(progress(change, 0.04, 1));
    const drop = smoothStep(progress(change, 0, 0.76));
    drawCenter(context, 1, mouth, drop, opening);
    if (markOpacity > 0) {
      context.save();
      context.globalAlpha = markOpacity;
      drawCreeperEyes(context, time);
      if (wordmark) drawWordmark(context, reveal, wordmark.startBaseline);
      context.restore();
    }
  } else if (time >= settleTime) {
    drawSpread(context, time);
  } else if (time < extensionStart) {
    const reach = verticalReach(time);
    context.fillRect(-halfStroke, wordTop * reach, thickness, (wordBottom - wordTop) * reach);
  } else if (time <= extensionPeak) {
    const tip = mix(halfStroke, extensionTip, drawn);
    context.translate(extensionOffset * drawn, 0);
    context.fill(lOutline(-halfStroke, tip + halfStroke, wordTop, wordBottom, 0));
  } else {
    const draw = easeOut(progress(time, extensionPeak, settleTime));
    const bevel = glyphBevel * smoothStep(progress(recoilTime, 0, 260));

    context.translate(extensionOffset * (1 - recoil), 0);
    context.fill(lOutline(mix(-halfStroke, -wordWidth / 2, slide), mix(centerStart + halfStroke, letterWidth, slide), wordTop, wordBottom, bevel));

    // The horizontal pieces supply the first part of each stroke, starting at the foot's right edge.
    context.strokeStyle = ink;
    context.lineWidth = thickness;
    traceC(context, mix(centerStart, centerX, slide), mix(rightStart - centerStart, centerWidth, slide), draw, wordTop, wordBottom, bevel);
    traceL(context, mix(rightStart, wordWidth / 2 - letterWidth, slide), mix(extensionTip - rightStart, letterWidth, slide), draw, wordTop, wordBottom, bevel);
  }
}

const overlay = document.getElementById('lcl-splash');
const canvas = overlay?.querySelector('canvas');
const context = canvas?.getContext('2d');
if (!context) return false;

const reduceMotion = matchMedia('(prefers-reduced-motion: reduce)').matches;
const animation = overlay.dataset.animation;
const animationEnabled = animation !== 'off';
const playMotion = animationEnabled && !reduceMotion;
const introDuration = animation === 'simple' ? simpleIntroDuration : fullIntroDuration;
const fontLoaded = dioxus.recv().then(registerFont);

let elapsed = playMotion ? 0 : introDuration;
let density = 1;
let exitProgress = null;
let showMark = animationEnabled;
function drawCurrentFrame() {
  drawFrame(canvas, context, elapsed, density, animation, exitProgress);
}

function resize() {
  const { width, height } = canvas.getBoundingClientRect();
  density = Math.min(window.devicePixelRatio || 1, 2);
  canvas.width = Math.round(width * density);
  canvas.height = Math.round(height * density);
  if (showMark) drawCurrentFrame();
}

function animate(update, length, start) {
  return new Promise((resolve) => {
    function tick(timestamp) {
      if (!overlay.isConnected) {
        resolve();
        return;
      }
      start ??= timestamp;
      const time = Math.min(length, timestamp - start);
      update(time);
      if (time < length) requestAnimationFrame(tick);
      else resolve(start + length);
    }
    requestAnimationFrame(tick);
  });
}

function waitForData() {
  if (overlay.dataset.ready === 'true') return Promise.resolve();
  return new Promise((resolve) => {
    const ready = new MutationObserver(() => {
      if (overlay.dataset.ready !== 'true') return;
      ready.disconnect();
      resolve();
    });
    ready.observe(overlay, { attributes: true, attributeFilter: ['data-ready'] });
  });
}

resize();
const observer = new ResizeObserver(resize);
observer.observe(canvas);
try {
  if (animation === 'simple' && playMotion) await fontLoaded;
  const played = playMotion ? animate((time) => {
    elapsed = time;
    drawCurrentFrame();
  }, introDuration) : Promise.resolve();
  const [introEnd] = await Promise.all([played, fontLoaded]);
  showMark = true;
  drawCurrentFrame();
  if (!animationEnabled) {
    // Let the completed mark paint before starting its one-second display time.
    await new Promise((resolve) => {
      requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(resolve, 1000)));
    });
  }
  dioxus.send(true);
  const revealStart = animation === 'simple' && overlay.dataset.ready === 'true' ? introEnd : undefined;
  await waitForData();
  if (playMotion) {
    await animate((time) => {
      exitProgress = time / revealDuration;
      drawCurrentFrame();
      overlay.dataset.revealActive = '';
      canvas.style.opacity = 1 - smoothStep(progress(exitProgress, .74, 1));
    }, revealDuration, revealStart);
  } else {
    await overlay.animate([{ opacity: 1 }, { opacity: 0 }], {
      duration: 240,
      easing: 'ease-out',
      fill: 'forwards',
    }).finished;
  }
  return true;
} finally {
  observer.disconnect();
}
