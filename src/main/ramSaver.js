// Ultra RAM Saver. The tabs themselves are put to sleep by the shell (src/renderer/app.js); this
// file decides which pages can sleep safely, remembers their place, and picks the low-memory
// Chromium settings, which only take effect when Link starts.
const { app, webContents } = require('electron');

let active = false; // whether this run of Link started with the low-memory settings

function applyStartupSwitches() {
  active = true;
  const sw = (name, value) => app.commandLine.appendSwitch(name, value);
  sw('enable-low-end-device-mode'); // smaller caches and picture buffers, meant for 1 GB devices
  sw('process-per-site'); // tabs of the same site share one process (different sites never do)
  sw('js-flags', '--optimize-for-size');
  sw('disable-features', 'SpareRendererForSitePerProcess'); // no empty process waiting for the next tab
}

// Pages you've typed or pasted into since they loaded. They stay awake while that text is still there.
const typedIn = new WeakSet();
function watchTyping(contents) {
  contents.on('before-input-event', (e, input) => { if (input.type === 'keyDown' && input.key.length === 1) typedIn.add(contents); });
  contents.on('context-menu', (e, p) => { if (p.isEditable) typedIn.add(contents); });
  contents.on('did-navigate', () => typedIn.delete(contents));
}

// Text that isn't a search, or files picked for upload.
const HAS_UNSAVED = `(() => {
  const search = (el) => el.type === 'search' || /search|combobox/.test(el.getAttribute('role') || '') || /^(q|query|search|s|p)$/i.test(el.name || '') || !!el.closest('[role=search]');
  const text = [...document.querySelectorAll('textarea, input, [contenteditable=""], [contenteditable=true], [contenteditable=plaintext-only]')];
  return text.some((el) => {
    if (el.type === 'file') return el.files.length > 0;
    if (el.tagName === 'INPUT' && !/^(text|email|tel|url|number|password|date|datetime-local|month|time|week)$/.test(el.type)) return false;
    return !search(el) && !el.disabled && !el.readOnly && (el.value ?? el.innerText).trim() !== '';
  });
})()`;

async function hasUnsaved(contents) {
  if (!typedIn.has(contents)) return false;
  const answers = contents.mainFrame.framesInSubtree.map((frame) => frame.executeJavaScript(HAS_UNSAVED).catch(() => false));
  const all = Promise.all(answers).then((list) => list.some(Boolean));
  // A page too busy to answer is doing something: leave it alone.
  return Promise.race([all, new Promise((resolve) => setTimeout(resolve, 1500, true))]);
}

// A sleeping tab's history, with its scroll position and form fields, is kept here (never on disk).
const sleeping = new Map();
let lastKey = 0;

// If the page can sleep, remembers its place and returns the key to wake it with. Otherwise null.
async function snapshot(id) {
  const contents = webContents.fromId(id);
  if (!contents || contents.isDestroyed()) return null;
  if (contents.isCurrentlyAudible() || contents.isBeingCaptured() || contents.isDevToolsOpened()) return null;
  if (await hasUnsaved(contents)) return null;
  if (contents.isDestroyed()) return null;
  const nav = contents.navigationHistory;
  const key = String(++lastKey);
  sleeping.set(key, { entries: nav.getAllEntries(), index: nav.getActiveIndex() });
  return key;
}

const forget = (key) => sleeping.delete(key);

// Waking up: the shell opens link://wake/<key>#<address>. Electron only takes a history back before
// the first page loads, so that address is removed as the tab attaches and the history goes in instead.
const waking = new WeakMap();
let next = null;
function onWillAttach(params) {
  const wake = /^link:\/\/wake\/(\d+)#(.*)$/s.exec(params.src || '');
  if (!wake) return;
  const saved = sleeping.get(wake[1]);
  sleeping.delete(wake[1]);
  if (saved) next = saved;
  params.src = saved ? '' : wake[2];
}
function onCreated(contents) {
  if (next) waking.set(contents, { ...next });
  next = null;
}
function onAttached(contents) {
  const saved = waking.get(contents);
  if (!saved) return;
  waking.delete(contents);
  contents.navigationHistory.restore(saved).catch(() => {}); // a page that fails to load shows its own error
}

// Memory Link uses right now, in MB. Windows reports what each process keeps to itself; elsewhere
// the working set is the closest there is (it counts shared memory more than once).
function usage() {
  const kb = app.getAppMetrics().reduce((sum, p) => sum + (p.memory.privateBytes ?? p.memory.workingSetSize), 0);
  return Math.round(kb / 1024);
}

function restart() {
  // Portable and AppImage builds run from a temporary copy, so start the real file again.
  app.relaunch({ execPath: process.env.PORTABLE_EXECUTABLE_FILE || process.env.APPIMAGE || process.execPath });
  app.quit();
}

module.exports = { applyStartupSwitches, watchTyping, snapshot, forget, onWillAttach, onCreated, onAttached, usage, restart, isActive: () => active };
