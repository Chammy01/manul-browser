/* Node suite for the pure coverflow drag decisions in newtab-drag.js
 * (run directly: `node newtab-drag.test.cjs`). A Rust test in internal.rs
 * runs this file when node is available and skips otherwise, mirroring the
 * reader sanitizer suite. */
'use strict';

const {
  dragExceedsThreshold,
  clampGalleryIndex,
  dragVelocity,
  targetIndexForDrag,
  resistedDragOffset,
  createClickGuard,
} = require('./newtab-drag.js');

let passed = 0;
const failures = [];
function check(name, condition) {
  if (condition) passed += 1;
  else failures.push(name);
}
function eq(name, actual, expected) {
  check(`${name} (got ${actual}, want ${expected})`, actual === expected);
}

const WIDE = { firstStep: 150, step: 86 };

// Threshold: below = click, at/above = drag.
eq('no movement is a click', dragExceedsThreshold(0, 0), false);
eq('3px right is a click', dragExceedsThreshold(3, 0), false);
eq('5px left is a click', dragExceedsThreshold(-5, 0), false);
eq('3-4-5 diagonal (5px) is a click', dragExceedsThreshold(3, 4), false);
check('4px is a click', dragExceedsThreshold(4, 0) === false);
eq('6px right is a drag', dragExceedsThreshold(6, 0), true);
eq('6px left is a drag', dragExceedsThreshold(-6, 0), true);
eq('vertical 6px is a drag', dragExceedsThreshold(0, 6), true);
eq('custom threshold respected', dragExceedsThreshold(9, 0, 10), false);

// Target index: short drags settle back, long drags advance by neighbour midpoints.
const base = { center: 3, count: 8, velocityX: 0, ...WIDE };
eq('no movement stays', targetIndexForDrag({ ...base, dx: 0 }), 3);
eq('short left drag (40px) settles back', targetIndexForDrag({ ...base, dx: -40 }), 3);
eq('left past first midpoint (80px) advances one', targetIndexForDrag({ ...base, dx: -80 }), 4);
eq('short right drag (-40px) settles back', targetIndexForDrag({ ...base, dx: 40 }), 3);
eq('right past first midpoint advances back one', targetIndexForDrag({ ...base, dx: 80 }), 2);
eq('long left drag matches coverflow midpoints then clamps', targetIndexForDrag({ ...base, dx: -500 }), 7); // 3 + 5, clamped
eq('two-step left drag', targetIndexForDrag({ ...base, dx: -200 }), 5);
eq('two-step right drag', targetIndexForDrag({ ...base, dx: 200 }), 1);

// Flick: a bounded velocity bonus moves at most one extra step.
eq('fast short left flick advances one', targetIndexForDrag({ ...base, dx: -20, velocityX: -2 }), 4);
eq('fast short right flick advances back one', targetIndexForDrag({ ...base, dx: 20, velocityX: 2 }), 2);
eq('huge velocity is capped', targetIndexForDrag({ ...base, dx: 0, velocityX: -99 }), 4);
eq('flick against the drag direction brakes to a stop', targetIndexForDrag({ ...base, dx: -30, velocityX: 2 }), 3);
eq('NaN inputs fall back safely', targetIndexForDrag({ ...base, dx: NaN, velocityX: NaN }), 3);

// Clamping at both ends.
eq('clamped at the last site', targetIndexForDrag({ center: 7, count: 8, dx: -900, velocityX: -2, ...WIDE }), 7);
eq('clamped at the first site', targetIndexForDrag({ center: 0, count: 8, dx: 900, velocityX: 2, ...WIDE }), 0);
eq('drag from the end inward still works', targetIndexForDrag({ center: 7, count: 8, dx: 80, velocityX: 0, ...WIDE }), 6);
eq('empty gallery clamps to 0', targetIndexForDrag({ center: 0, count: 0, dx: -80, velocityX: 0, ...WIDE }), 0);
eq('clampGalleryIndex caps high', clampGalleryIndex(99, 8), 7);
eq('clampGalleryIndex caps low', clampGalleryIndex(-4, 8), 0);
eq('clampGalleryIndex rounds', clampGalleryIndex(2.6, 8), 3);

// Resistance while leaning past an end.
eq('inward drag is unresisted', resistedDragOffset(-120, 0, 8), -120);
eq('outward at the start is damped', resistedDragOffset(120, 0, 8), 42);
eq('outward at the end is damped', resistedDragOffset(-120, 7, 8), -42);
eq('outward resistance is capped', resistedDragOffset(1000, 0, 8), 48);
eq('middle drags are unresisted', resistedDragOffset(120, 3, 8), 120);

// Velocity from samples (last 120ms only, bounded).
eq('velocity of still samples', dragVelocity([{ x: 0, t: 0 }, { x: 0, t: 50 }]), 0);
eq('velocity leftward', dragVelocity([{ x: 100, t: 0 }, { x: 50, t: 50 }]), -1);
check('velocity is clamped', dragVelocity([{ x: 0, t: 0 }, { x: 1000, t: 10 }]) === 2.5);
eq('velocity ignores stale samples', dragVelocity([{ x: 0, t: 0 }, { x: 100, t: 1000 }, { x: 110, t: 1050 }]), 0.2);
eq('single sample has no velocity', dragVelocity([{ x: 5, t: 5 }]), 0);

// Click-guard lifecycle: arm once, consume once, clear resets.
{
  const guard = createClickGuard();
  eq('guard starts clear', guard.consume(), false);
  guard.arm();
  eq('guard is armed after a drag', guard.armed, true);
  eq('post-drag click is suppressed once', guard.consume(), true);
  eq('the next click passes', guard.consume(), false);
  guard.arm();
  guard.clear();
  eq('clear (next pointerdown / timeout) disarms', guard.consume(), false);
  guard.arm();
  guard.arm();
  eq('double arm still suppresses only once', guard.consume(), true);
  eq('and then passes', guard.consume(), false);
}

if (failures.length > 0) {
  console.error('FAILURES:\n' + failures.map((f) => ' - ' + f).join('\n'));
  process.exit(1);
}
console.log('newtab drag decisions: ' + passed + ' checks passed');
