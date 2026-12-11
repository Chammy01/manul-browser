'use strict';

/* Pure drag-decision helpers for the Manul Dark coverflow gallery on the
 * new-tab page. Loaded as a classic script before newtab.js in the browser
 * (window.NtabDrag) and via require() under node (newtab-drag.test.cjs).
 * Nothing here touches the DOM, timers or window at load time.
 *
 * Sign conventions: dx/velocityX are pointer motion in px / px-per-ms
 * (positive = right). Dragging left (negative) advances to later sites.
 * firstStep is the on-screen distance from the centre tile to its neighbour
 * (150px wide layout, 118px narrow); step is the further neighbour spacing
 * (86px / 60px), matching placeGallery() in newtab.js. */

const NTAB_DRAG_THRESHOLD_PX = 6;
const NTAB_FLICK_WINDOW_MS = 120;
const NTAB_FLICK_MAX_PX_PER_MS = 2.5;
const NTAB_RESIST_FACTOR = 0.35;
const NTAB_RESIST_MAX_PX = 48;

function finiteOr(value, fallback) {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

/* Below the threshold the press is a plain click/tap; at or above it, a drag. */
function dragExceedsThreshold(dx, dy, threshold) {
  const limit = finiteOr(threshold, NTAB_DRAG_THRESHOLD_PX);
  return Math.hypot(finiteOr(dx, 0), finiteOr(dy, 0)) >= limit;
}

function clampGalleryIndex(index, count) {
  const n = Math.max(0, Math.floor(finiteOr(count, 0)));
  if (n === 0) return 0;
  return Math.max(0, Math.min(n - 1, Math.round(finiteOr(index, 0))));
}

/* Velocity in px/ms from samples [{x, t}], using only the most recent
 * NTAB_FLICK_WINDOW_MS, clamped to a bounded range. */
function dragVelocity(samples) {
  if (!Array.isArray(samples) || samples.length < 2) return 0;
  const last = samples[samples.length - 1];
  const lastT = finiteOr(last && last.t, 0);
  const lastX = finiteOr(last && last.x, 0);
  let first = last;
  for (const sample of samples) {
    const t = finiteOr(sample && sample.t, 0);
    if (lastT - t <= NTAB_FLICK_WINDOW_MS) { first = sample; break; }
  }
  const dt = lastT - finiteOr(first && first.t, 0);
  if (dt <= 0) return 0;
  const raw = (lastX - finiteOr(first && first.x, 0)) / dt;
  return Math.max(-NTAB_FLICK_MAX_PX_PER_MS, Math.min(NTAB_FLICK_MAX_PX_PER_MS, raw));
}

/* Index to settle on after a drag. Distance decides by the coverflow's own
 * neighbour midpoints; a flick adds at most one neighbour-step of projected
 * travel (velocity clamped, then the bonus capped at half of firstStep, so
 * a short drag can be tipped over a midpoint but never reversed). The result
 * is always clamped to [0, count - 1]. */
function targetIndexForDrag(options) {
  const { center, count, dx, velocityX, firstStep, step } = options || {};
  const n = Math.max(0, Math.floor(finiteOr(count, 0)));
  if (n === 0) return 0;
  const stride0 = Math.max(1, finiteOr(firstStep, 150));
  const strideN = Math.max(1, finiteOr(step, 86));
  const velocity = Math.max(
    -NTAB_FLICK_MAX_PX_PER_MS,
    Math.min(NTAB_FLICK_MAX_PX_PER_MS, finiteOr(velocityX, 0)),
  );
  const bonus = Math.max(-stride0 / 2, Math.min(stride0 / 2, velocity * NTAB_FLICK_WINDOW_MS));
  const projected = finiteOr(dx, 0) + bonus;
  const forward = -projected; // positive: pointer moved left, advance
  const distance = Math.abs(forward);
  let steps = 0;
  let travelled = 0;
  let stride = stride0;
  while (steps < n - 1 && distance >= travelled + stride / 2) {
    steps += 1;
    travelled += stride;
    stride = strideN;
  }
  const from = clampGalleryIndex(center, n);
  return clampGalleryIndex(from + (forward >= 0 ? steps : -steps), n);
}

/* Visual offset while dragging past either end: damped and capped so the
 * gallery leans instead of following the pointer off the edge. */
function resistedDragOffset(dx, center, count) {
  const value = finiteOr(dx, 0);
  const n = Math.max(0, Math.floor(finiteOr(count, 0)));
  if (n === 0) return 0;
  const at = clampGalleryIndex(center, n);
  const outward = (at === 0 && value > 0) || (at === n - 1 && value < 0);
  if (!outward) return value;
  return Math.sign(value) * Math.min(Math.abs(value) * NTAB_RESIST_FACTOR, NTAB_RESIST_MAX_PX);
}

/* One-shot click suppressor: arm() after a drag ends, consume() answers true
 * exactly once for the click that follows the drag. newtab.js clears it on
 * the next pointerdown or after a timeout as a backstop. */
function createClickGuard() {
  let armed = false;
  return {
    arm() { armed = true; },
    clear() { armed = false; },
    consume() {
      const was = armed;
      armed = false;
      return was;
    },
    get armed() { return armed; },
  };
}

const NtabDrag = {
  NTAB_DRAG_THRESHOLD_PX,
  dragExceedsThreshold,
  clampGalleryIndex,
  dragVelocity,
  targetIndexForDrag,
  resistedDragOffset,
  createClickGuard,
};

if (typeof module !== 'undefined' && module.exports) {
  module.exports = NtabDrag;
}

if (typeof window !== 'undefined') {
  window.NtabDrag = NtabDrag;
}
