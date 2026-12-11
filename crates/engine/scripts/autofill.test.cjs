/* Node suite for the pure signup classifier in autofill.js
 * (run directly: `node autofill.test.cjs`). The classifier lives between
 * the PURE markers inside the injected IIFE; this suite slices that block
 * out and evaluates it, so the tested code is exactly the injected code.
 * A Rust test in autofill.rs runs this file when node is available and
 * skips otherwise, mirroring reader.test.cjs / newtab-drag.test.cjs. */
'use strict';

const fs = require('fs');
const path = require('path');

const source = fs.readFileSync(path.join(__dirname, 'autofill.js'), 'utf8');
const start = source.indexOf('/* PURE-START */');
const end = source.indexOf('/* PURE-END */');
const block = source.slice(start, end);
const { classifySignup } = new Function(block + '\nreturn {classifySignup};')();

let passed = 0;
const failures = [];
function check(name, condition) {
  if (condition) passed += 1;
  else failures.push(name);
}
function eq(name, actual, expected) {
  check(`${name} (got ${JSON.stringify(actual)}, want ${JSON.stringify(expected)})`,
    JSON.stringify(actual) === JSON.stringify(expected));
}

// The pure block must stay DOM-free so node (and the page) can both run it.
check('pure block touches no DOM', !/document|window|location/.test(block));
check('pure block defines classifySignup', typeof classifySignup === 'function');

const pw = (over = {}) => ({
  type: 'password', autocomplete: '', name: '', id: '', visible: true,
  formId: '', value: '', minLength: null, maxLength: null, ...over,
});
const targets = (fields) => classifySignup(fields).targets;

// autocomplete="new-password" alone qualifies (single field signup).
eq('new-password single', targets([pw({ autocomplete: 'new-password' })]), [0]);
eq('new-password token among others, any case',
  targets([pw({ autocomplete: 'section skick NEW-Password' })]), [0]);
eq('new-password reports signup', classifySignup([pw({ autocomplete: 'new-password' })]).signup, true);
// A new-password field never targets a current-password companion.
eq('new + current targets only new',
  targets([pw({ autocomplete: 'current-password' }), pw({ autocomplete: 'new-password' })]), [1]);
// A field carrying both tokens is treated as current (never filled).
eq('both tokens is never a target',
  targets([pw({ autocomplete: 'current-password new-password' })]), []);

// Two visible password fields, no autocomplete hints: signup.
eq('two password fields', targets([pw(), pw()]), [0, 1]);
// Password + confirm matched by name/id (verify/retype spellings too).
eq('password + confirm by name',
  targets([pw({ name: 'password' }), pw({ name: 'confirm_password' })]), [0, 1]);
eq('password + verify by id',
  targets([pw(), pw({ id: 'password_verify' })]), [0, 1]);
eq('password + retype by name',
  targets([pw({ name: 'newPassword' }), pw({ name: 'retype-password' })]), [0, 1]);
// A lone confirm-named field has nothing alongside it: no match.
eq('lone confirm field does not match', targets([pw({ name: 'confirm_password' })]), []);

// Change-password: current plus new fields targets only the new ones.
eq('change-password (current + 2 new)',
  targets([pw({ autocomplete: 'current-password' }), pw({ autocomplete: 'new-password' }),
    pw({ autocomplete: 'new-password' })]), [1, 2]);
eq('change-password without autocomplete on the new fields',
  targets([pw({ autocomplete: 'current-password' }), pw(), pw()]), [1, 2]);
eq('change-password single new field',
  targets([pw({ autocomplete: 'current-password' }), pw()]), [1]);
// Two current-password fields are not a change-password form.
eq('two current-password fields do not match',
  targets([pw({ autocomplete: 'current-password' }), pw({ autocomplete: 'current-password' })]), []);

// Plain login forms must never match.
eq('single password (login) does not match', targets([pw()]), []);
eq('login with current-password does not match',
  targets([pw({ autocomplete: 'current-password' })]), []);
eq('login with username field does not match',
  targets([pw({ type: 'text', name: 'user' }), pw({ autocomplete: 'current-password' })]), []);

// Hidden, disabled and readonly fields are ignored.
eq('hidden second field ignored', targets([pw(), pw({ visible: false })]), []);
eq('disabled second field ignored', targets([pw(), pw({ disabled: true })]), []);
eq('readonly second field ignored', targets([pw(), pw({ readonly: true })]), []);
eq('hidden new-password ignored', targets([pw({ autocomplete: 'new-password', visible: false })]), []);
eq('hidden current does not block a signup pair',
  targets([pw({ autocomplete: 'current-password', visible: false }), pw(), pw()]), [1, 2]);

// More than four targets are capped at four, in DOM order.
eq('six fields capped at four', targets([pw(), pw(), pw(), pw(), pw(), pw()]), [0, 1, 2, 3]);

// Fields in different forms are never mixed into one signup form.
eq('one password per form does not match',
  targets([pw({ formId: 'a' }), pw({ formId: 'b' })]), []);
eq('qualifying form wins, other form untouched',
  targets([pw({ formId: 'a', autocomplete: 'new-password' }), pw({ formId: 'b' })]), [0]);
eq('two fields in the second form only',
  targets([pw({ formId: 'a' }), pw({ formId: 'b' }), pw({ formId: 'b' })]), [1, 2]);
// No-form fields group together; null/undefined formId is the no-form group.
eq('no-form pair matches', targets([pw({ formId: '' }), pw({ formId: null })]), [0, 1]);

// Non-empty values do not change classification (the fill step skips
// user-typed fields; that is not the classifier's job).
eq('pre-filled field still classifies',
  targets([pw({ autocomplete: 'new-password', value: 'already-typed' })]), [0]);

// Degenerate inputs.
eq('empty list', classifySignup([]).signup, false);
eq('null input', classifySignup(null).signup, false);
eq('non-password fields ignored',
  targets([pw({ type: 'text', name: 'confirm_password' }), pw({ type: 'text' })]), []);

// min/max aggregation over the capped targets.
{
  const result = classifySignup([
    pw({ autocomplete: 'new-password', minLength: 8, maxLength: 64 }),
    pw({ minLength: 12, maxLength: 32 }),
  ]);
  eq('fields count', result.fields, 2);
  eq('min is the largest minlength', result.min, 12);
  eq('max is the smallest maxlength', result.max, 32);
}
{
  const result = classifySignup([
    pw({ autocomplete: 'new-password', minLength: 0, maxLength: 2000 }),
    pw({ minLength: -1, maxLength: 0 }),
    pw({ minLength: 1025, maxLength: null }),
  ]);
  eq('absurd lengths ignored -> null min', result.min, null);
  eq('absurd lengths ignored -> null max', result.max, null);
}
{
  const result = classifySignup([
    pw({ autocomplete: 'new-password', minLength: 8.5, maxLength: '64' }),
  ]);
  eq('non-integer lengths ignored -> null min', result.min, null);
  eq('non-numeric lengths ignored -> null max', result.max, null);
}
{
  // Contradictory lengths aggregate raw; Rust rejects min > max.
  const result = classifySignup([
    pw({ autocomplete: 'new-password', minLength: 20, maxLength: 10 }),
  ]);
  eq('contradictory lengths pass through (Rust rejects)', [result.min, result.max], [20, 10]);
}

if (failures.length > 0) {
  console.error('FAILURES:\n' + failures.map((f) => ' - ' + f).join('\n'));
  process.exit(1);
}
console.log('autofill signup classifier: ' + passed + ' checks passed');
