import init, { processPdf, defaultOutputName } from './pkg/pdf_filter_next_wasm.df34adaa23.js';

const $ = (id) => document.getElementById(id);
const state = { files: [], busy: false, outFiles: [], saveDir: null };
let engineReady = false;

// --- engine loading -------------------------------------------------------
async function loadEngine() {
  $('status').textContent = 'Loading engineâ€¦';
  $('status').classList.remove('warn');
  try {
    await init();
    engineReady = true;
    window.__engineReady = true;
    $('status').textContent = 'Engine ready. Add PDF files.';
  } catch (err) {
    engineReady = false;
    $('status').textContent = 'Failed to load engine: ' + (err && err.message ? err.message : err);
    $('status').classList.add('warn');
  }
  renderControls();
}
loadEngine();

// --- file selection -------------------------------------------------------
const drop = $('drop');
drop.addEventListener('click', () => $('file').click());
$('file').addEventListener('change', () => { addFiles($('file').files); $('file').value = ''; });
drop.addEventListener('dragover', (e) => { e.preventDefault(); drop.classList.add('drag'); });
drop.addEventListener('dragleave', () => drop.classList.remove('drag'));
drop.addEventListener('drop', (e) => {
  e.preventDefault();
  drop.classList.remove('drag');
  addFiles(e.dataTransfer.files);
});

function addFiles(list) {
  for (const f of list) {
    if (!/\.pdf$/i.test(f.name)) continue;
    if (state.files.some((x) => x.name === f.name && x.size === f.size)) continue;
    state.files.push(f);
  }
  renderFiles();
}

$('clear').addEventListener('click', () => { state.files = []; renderFiles(); });
$('find').addEventListener('input', renderControls);

function renderControls() {
  if (state.busy) return;
  const has = state.files.length > 0 && engineReady;
  $('run').disabled = !has;
  $('runReplaceOnly').disabled = !has || !$('find').value;
}

function renderFiles() {
  const ul = $('files');
  ul.innerHTML = '';
  for (const f of state.files) {
    const li = document.createElement('li');
    const name = document.createElement('span');
    name.textContent = f.name;
    const size = document.createElement('span');
    size.textContent = (f.size / 1024).toFixed(0) + ' KB';
    li.append(name, size);
    ul.append(li);
  }
  renderControls();
}

// --- processing -----------------------------------------------------------
function readSettings() {
  const mod = parseInt($('mod').value, 10);
  const residue = parseInt($('residue').value, 10);
  if (!Number.isInteger(mod) || mod < 1) throw new Error('Mod must be a positive whole number.');
  if (!Number.isInteger(residue) || residue < 0 || residue >= mod) throw new Error('Residue must be between 0 and ' + (mod - 1) + ' for mod ' + mod + '.');
  return {
    mod,
    residue,
    exclude: $('exclude').checked,
    prefix: $('prefix').value,
    suffix: $('suffix').value,
    replaceSuffix: $('replaceSuffix').value,
    find: $('find').value,
    replacement: $('replace').value,
    ignoreCase: $('ignore').checked,
    all: $('all').checked,
  };
}

// Live name previews: the dynamic residue/mod part is never typed by hand.
function renderPreviews() {
  const mod = parseInt($('mod').value, 10);
  const residue = parseInt($('residue').value, 10);
  const ok = Number.isInteger(mod) && mod >= 1 && Number.isInteger(residue) && residue >= 0 && residue < mod;
  const keepEl = $('previewKeep');
  const excEl = $('previewExclude');
  const repEl = $('previewReplace');
  if (!ok) {
    keepEl.textContent = 'â€”';
    excEl.textContent = 'â€”';
    repEl.textContent = 'â€”';
    return;
  }
  const stem = 'book';
  const suffix = $('suffix').value;
  const prefix = $('prefix').value;
  const repSuffix = $('replaceSuffix').value;
  const tag = '_' + residue + 'mod' + mod;
  keepEl.textContent = stem + tag + suffix + '.pdf';
  excEl.textContent = prefix + stem + '.pdf';
  repEl.textContent = stem + '_replaced' + repSuffix + '.pdf';
}
renderPreviews();
for (const id of ['mod', 'residue', 'suffix', 'prefix', 'replaceSuffix']) {
  $(id).addEventListener('input', renderPreviews);
}

async function run(replaceOnly) {
  if (state.busy || !engineReady) return;
  let s;
  try { s = readSettings(); } catch (err) { $('status').textContent = err.message; $('status').classList.add('warn'); return; }
  if (replaceOnly && !s.find) { $('status').textContent = 'Replace text only needs Find text.'; $('status').classList.add('warn'); return; }

  // Previous results are dropped so large outputs do not stack up.
  state.outFiles = [];
  const dl = $('dl');
  dl.classList.remove('visible');
  dl.innerHTML = '';

  state.busy = true;
  $('run').disabled = $('runReplaceOnly').disabled = true;
  $('status').classList.remove('warn');
  $('status').textContent = 'Processing ' + state.files.length + ' file(s)â€¦';
  await new Promise((r) => setTimeout(r, 0));

  let logText = '';
  let ok = 0;
  for (const file of state.files) {
    const t0 = performance.now();
    try {
      // Read the file into WASM, run the full pipeline (replace + filter in
      // one load/save), copy the result out as a Blob.
      const buf = new Uint8Array(await file.arrayBuffer());
      const result = processPdf(buf, s.mod, s.residue, s.exclude, s.find || null, s.replacement, s.ignoreCase, s.all, replaceOnly);
      const outputName = defaultOutputName(file.name, s.mod, s.residue, s.exclude, s.suffix, s.prefix, replaceOnly, '_replaced', s.replaceSuffix);
      const blob = new Blob([result.data], { type: 'application/pdf' });
      state.outFiles.push({ name: outputName, blob });
      const ms = (performance.now() - t0).toFixed(0);
      logText += file.name + ': ' + result.log.trim() + ' -> ' + outputName + ' (' + ms + ' ms)\n';
      ok++;
    } catch (err) {
      logText += 'Error processing ' + file.name + ': ' + (err && err.message ? err.message : err) + '\n';
    }
  }
  logText += 'Done: ' + ok + '/' + state.files.length + ' file(s) processed.\n';
  if (ok !== state.files.length) logText += 'Some files failed - see the errors above.\n';
  $('log').textContent = logText;
  $('status').textContent = 'Done: ' + ok + '/' + state.files.length + ' file(s) processed.';
  if (ok !== state.files.length) $('status').classList.add('warn');
  state.busy = false;
  renderFiles();
  renderDownloads();
}

$('run').addEventListener('click', () => run(false));
$('runReplaceOnly').addEventListener('click', () => run(true));

// --- outputs ---------------------------------------------------------------
// Result files stay in memory for this tab until the next run replaces them.
// Downloading writes them into the browser's normal download folder (usually
// Downloads); the page itself stores nothing on disk.
function downloadBlob(name, blob) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.style.display = 'none';
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60000);
}

function renderDownloads() {
  const box = $('dl');
  box.innerHTML = '';
  if (!state.outFiles.length) return;
  box.classList.add('visible');

  const label = document.createElement('span');
  label.textContent = 'Results (' + state.outFiles.length + '):';
  label.style.color = 'var(--muted)';
  box.append(label);

  for (const item of state.outFiles) {
    const a = document.createElement('a');
    a.href = '#';
    a.textContent = item.name;
    a.style.color = 'var(--accent)';
    a.addEventListener('click', (e) => { e.preventDefault(); downloadBlob(item.name, item.blob); });
    box.append(a);
  }

  const hint = document.createElement('div');
  hint.style.cssText = 'flex-basis:100%;color:var(--muted);font-size:12px;margin-top:2px;';
  box.append(hint);

  if (state.outFiles.length > 1) {
    const zipBtn = document.createElement('button');
    zipBtn.className = 'ghost';
    zipBtn.textContent = 'Download all (' + state.outFiles.length + ') as .zip';
    zipBtn.onclick = async () => {
      zipBtn.disabled = true;
      zipBtn.textContent = 'Zippingâ€¦';
      try {
        const zip = await buildZip(state.outFiles);
        downloadBlob('pdf-filter-next.zip', zip);
        hint.textContent = 'Saved pdf-filter-next.zip (all results in one archive) to your download folder.';
        hint.style.color = 'var(--ok)';
      } catch (err) {
        hint.textContent = 'Could not build the zip: ' + (err && err.message ? err.message : err);
        hint.style.color = 'var(--err)';
      }
      zipBtn.disabled = false;
      zipBtn.textContent = 'Download all (' + state.outFiles.length + ') as .zip';
    };
    box.append(zipBtn);
  }

  const fsa = !!(window.showDirectoryPicker && window.isSecureContext);
  if (fsa) {
    const dirBtn = document.createElement('button');
    dirBtn.className = 'ghost';
    dirBtn.textContent = state.saveDir ? 'Change save folderâ€¦' : 'Save to a folderâ€¦';
    dirBtn.onclick = async () => {
      try {
        const dir = await window.showDirectoryPicker({ mode: 'readwrite' });
        state.saveDir = dir;
        for (const item of state.outFiles) await writeBlob(dir, item.name, item.blob);
        hint.textContent = 'Saved ' + state.outFiles.length + ' file(s) to "' + dir.name + '". Click a name or "Download all" to also get a download copy.';
        hint.style.color = 'var(--ok)';
        dirBtn.textContent = 'Change save folderâ€¦';
      } catch (err) {
        if (err && err.name !== 'AbortError') { hint.textContent = 'Could not save to folder: ' + (err.message || err); hint.style.color = 'var(--err)'; }
      }
    };
    box.append(dirBtn);
  }

  hint.textContent = fsa
    ? 'Click a name to download one file, or use "Save to a folderâ€¦" to pick a folder once. Downloads go to your browser\'s download folder.'
    : 'Click a name to download it, or "Download all" to get one .zip with every result. Downloads go to your browser\'s download folder.';
}

async function writeBlob(dir, name, blob) {
  const fh = await dir.getFileHandle(name, { create: true });
  const w = await fh.createWritable();
  await w.write(blob);
  await w.close();
}

// Minimal store-only ZIP writer (no compression: PDFs are already
// compressed). Works in every browser; streams the sources straight into
// the archive so the PDFs are not copied into intermediate arrays.
let crcTable = null;
function crc32(bytes, crc = 0xFFFFFFFF) {
  if (!crcTable) {
    crcTable = new Uint32Array(256);
    for (let n = 0; n < 256; n++) {
      let c = n;
      for (let k = 0; k < 8; k++) c = (c & 1) ? (0xEDB88320 ^ (c >>> 1)) : (c >>> 1);
      crcTable[n] = c >>> 0;
    }
  }
  for (let i = 0; i < bytes.length; i++) crc = crcTable[(crc ^ bytes[i]) & 0xFF] ^ (crc >>> 8);
  return (crc ^ 0xFFFFFFFF) >>> 0;
}

function dosDateTime(d = new Date()) {
  const time = ((d.getHours() & 31) << 11) | ((d.getMinutes() & 63) << 5) | (Math.floor(d.getSeconds() / 2) & 31);
  const date = (((d.getFullYear() - 1980) & 127) << 9) | (((d.getMonth() + 1) & 15) << 5) | (d.getDate() & 31);
  return { time, date };
}

function u16(n) { return new Uint8Array([n & 255, (n >>> 8) & 255]); }
function u32(n) { return new Uint8Array([n & 255, (n >>> 8) & 255, (n >>> 16) & 255, (n >>> 24) & 255]); }

async function buildZip(files) {
  const enc = new TextEncoder();
  const { time, date } = dosDateTime();
  const parts = [];
  const central = [];
  let offset = 0;
  for (const f of files) {
    const data = new Uint8Array(await f.blob.arrayBuffer());
    const name = enc.encode(f.name);
    const crc = crc32(data);
    const local = new Uint8Array(30 + name.length);
    const lv = new DataView(local.buffer);
    lv.setUint32(0, 0x04034b50, true);
    lv.setUint16(4, 20, true);          // version needed
    lv.setUint16(6, 0x0800, true);      // UTF-8 names
    lv.setUint16(8, 0, true);           // method: store
    lv.setUint16(10, time, true);
    lv.setUint16(12, date, true);
    lv.setUint32(14, crc, true);
    lv.setUint32(18, data.length, true);
    lv.setUint32(22, data.length, true);
    lv.setUint16(26, name.length, true);
    lv.setUint16(28, 0, true);
    local.set(name, 30);
    parts.push(local, data);

    const cen = new Uint8Array(46 + name.length);
    const cv = new DataView(cen.buffer);
    cv.setUint32(0, 0x02014b50, true);
    cv.setUint16(4, 20, true);          // version made by
    cv.setUint16(6, 20, true);          // version needed
    cv.setUint16(8, 0x0800, true);
    cv.setUint16(10, 0, true);
    cv.setUint16(12, time, true);
    cv.setUint16(14, date, true);
    cv.setUint32(16, crc, true);
    cv.setUint32(20, data.length, true);
    cv.setUint32(24, data.length, true);
    cv.setUint16(28, name.length, true);
    cv.setUint16(30, 0, true);
    cv.setUint16(32, 0, true);
    cv.setUint16(34, 0, true);
    cv.setUint16(36, 0, true);
    cv.setUint32(38, 0, true);          // external attrs
    cv.setUint32(42, offset, true);     // local header offset
    cen.set(name, 46);
    central.push(cen);
    offset += local.length + data.length;
  }
  const cenSize = central.reduce((n, c) => n + c.length, 0);
  const end = new Uint8Array(22);
  const ev = new DataView(end.buffer);
  ev.setUint32(0, 0x06054b50, true);
  ev.setUint16(4, 0, true);
  ev.setUint16(6, 0, true);
  ev.setUint16(8, files.length, true);
  ev.setUint16(10, files.length, true);
  ev.setUint32(12, cenSize, true);
  ev.setUint32(16, offset, true);
  ev.setUint16(20, 0, true);
  return new Blob([...parts, ...central, end], { type: 'application/zip' });
}
