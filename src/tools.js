'use strict';
/* Tools window. Uses `$`, `api`, `queue`, `curId`, `escapeHtml` from index.html. The backend (`ffmpeg_run`, jobs.rs) does
   the work from the options picked here; the size and length figures on screen are estimates. */
(() => {
const dlg = $('tools');
const q = s => dlg.querySelector(s);
const mmss = s => { s = Math.max(0, Math.round(s)); return Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0'); };
const mbs = x => x >= 100 ? Math.round(x) + ' MB' : x >= 10 ? x.toFixed(1) + ' MB' : x.toFixed(2) + ' MB';
const lsGet = k => { try { return localStorage.getItem(k); } catch (e) { return null; } };
const lsSet = (k, v) => { try { localStorage.setItem(k, v); } catch (e) {} };
const baseName = p => p.split(/[\\/]/).pop();
const VIDEO_EXT = ['mp4','mov','mkv','avi','m4v','webm','wmv','mts','m2ts','ts','flv','3gp','mpg','mpeg'];
const AUDIO_EXT = ['mp3','wav','m4a','aac','flac','ogg','opus'];
const IMAGE_EXT = ['jpg','jpeg','png','webp','bmp','tif','tiff','heic','avif','gif'];

let media = null;   // the video / audio file for the video tools: {path, name, ...ffmpeg_info}
let photo = null;   // the picture for the image tool
let cur = 'convert', S = {}, active = 0, jobId = 0, prevTimer = 0;

// one line-icon set, 24 grid, 1.5 stroke
const ico = d => `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">${d}</svg>`;
const TOOLS = [
  { id:'convert', i:ico('<path d="M4 8h13l-3-3M20 16H7l3 3"/>'), name:'Convert',          sub:'Any format to any format' },
  { id:'hdr',     i:ico('<circle cx="12" cy="12" r="8"/><path d="M12 4v16" /><path d="M12 8h4M12 12h6M12 16h4"/>'), name:'HDR to SDR',       sub:'Fix washed-out HDR videos' },
  { id:'trim',    i:ico('<circle cx="6" cy="6" r="2.5"/><circle cx="6" cy="18" r="2.5"/><path d="M8 7.5L20 18M8 16.5L20 6"/>'), name:'Trim / cut',       sub:'Keep just the part you want' },
  { id:'audio',   i:ico('<path d="M4 10v4M8 6v12M12 3v18M16 8v8M20 11v2"/>'), name:'Audio extractor',  sub:'Pull the sound out of a video' },
  { id:'size',    i:ico('<path d="M12 3v12M7 10l5 5 5-5M5 20h14"/>'), name:'Target size',      sub:'Shrink a video to an exact size' },
  { id:'image',   i:ico('<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="1.5"/><path d="M21 16l-5-5-9 9"/>'), name:'Image compressor', sub:'Smaller photos, same look' },
  { id:'shot',    i:ico('<path d="M4 8V5a1 1 0 011-1h3M16 4h3a1 1 0 011 1v3M20 16v3a1 1 0 01-1 1h-3M8 20H5a1 1 0 01-1-1v-3"/>'), name:'Screenshot',       sub:'Shortcut, markup, Beautify' },
  { id:'ai',      i:ico('<path d="M9 3v5M15 3v5M6 8h12v3a6 6 0 01-12 0zM12 17v4"/>'), name:'Connect to AI',    sub:'Let Codex or Claude use MyBrake' },
];

/* ---------- small building blocks ---------- */
const seg = (id, opts, cur) => `<div class="t-seg" id="${id}">${opts.map(o => `<button data-v="${o}" aria-pressed="${o === cur}">${o}</button>`).join('')}</div>`;
const sw = (id, on, dis) => `<button class="t-sw" id="${id}" role="switch" aria-checked="${!!on}" ${dis ? 'disabled' : ''}></button>`;
const row = (t, s, ctl) => `<div class="t-row"><div class="t"><b>${t}</b>${s ? `<span>${s}</span>` : ''}</div>${ctl}</div>`;
const runBar = label => `<button class="t-go" id="tGo">${label}</button><div class="t-prog" id="tProg"><i></i></div><div class="t-msg" id="tMsg"></div>`;
const pick = (e, fn) => { const b = e.target.closest('button'); if (!b) return; b.parentElement.querySelectorAll('button').forEach(x => x.setAttribute('aria-pressed', x === b)); fn(b.dataset.v); };
const flip = el => { const on = el.getAttribute('aria-checked') !== 'true'; el.setAttribute('aria-checked', on); return on; };
const fileBar = (f, kind) => `<div class="t-file"><div class="t"><b>${escapeHtml(f.name)}</b><span>${
  kind === 'image' ? `${f.w}×${f.h} · ${mbs(f.size / 1048576)}`
  : `${f.hasVideo ? f.w + '×' + f.h + ' · ' : ''}${mmss(f.duration)} · ${mbs(f.size / 1048576)}${f.hdr ? ' · HDR' : ''}`}</span></div><button class="lnk" id="tPick">Choose another file</button></div>`;
const needFile = kind => `<div class="t-empty"><div>${kind === 'image' ? 'Choose a picture to start.' : 'Choose a video to start.'}</div><button class="t-go" id="tPick" style="width:auto;padding:12px 28px">Choose a file</button></div>`;

/* ---------- backend or demo ---------- */
const DEMO = { duration:150, w:1920, h:1080, vcodec:'hevc', acodec:'aac', hasVideo:true, hasAudio:true, hdr:'pq', size:412e6 };
async function readInfo(path) { return api ? api.invoke('ffmpeg_info', { path }) : { ...DEMO, w: /\.(jpe?g|png)$/i.test(path) ? 4032 : DEMO.w, h: /\.(jpe?g|png)$/i.test(path) ? 3024 : DEMO.h }; }
async function choose(kind) {
  if (!api) return kind === 'image' ? 'D:\\Photos\\IMG_4821.jpg' : 'D:\\Videos\\beach-trip.mov';
  const exts = kind === 'image' ? IMAGE_EXT : [...VIDEO_EXT, ...AUDIO_EXT];
  const r = await T.dialog.open({ multiple:false, filters:[{ name: kind === 'image' ? 'Pictures' : 'Video and audio', extensions: exts }] });
  return Array.isArray(r) ? r[0] : r;
}
async function load(kind, path) {
  if (!path) return;
  try {
    const info = await readInfo(path);
    const f = { path, name: baseName(path), ...info };
    if (kind === 'image') photo = f; else media = f;
    S = {};                                   // fresh settings for the new file
    open(cur);
  } catch (e) { setMsg(String(e), false); }
}

/* ---------- running a job ---------- */
function setMsg(text, ok, path) {
  const m = q('#tMsg'); if (!m) return;
  m.className = 't-msg ' + (ok ? 'ok' : 'bad'); m.style.display = 'flex';
  m.innerHTML = `<span>${escapeHtml(text)}${path ? ' <button class="lnk" id="tShow">Show in folder</button>' : ''}</span>`;
  if (path) q('#tShow').onclick = () => api && api.invoke('reveal', { path });
}
if (api) api.listen('tool-progress', e => {
  if (e.payload.id !== active) return;
  const bar = q('#tProg i'); if (bar) bar.style.width = Math.min(100, e.payload.pct) + '%';
});
/* what() -> {kind, f, opts}: the tool, the file and the picked options */
async function go(label, what) {
  const btn = q('#tGo'), prog = q('#tProg'), bar = q('#tProg i');
  if (active) { if (api) api.invoke('tool_cancel'); else active = 0; return; }
  q('#tMsg').style.display = 'none';
  const { kind, f, opts } = what();
  const id = active = ++jobId;
  btn.textContent = 'Cancel'; btn.classList.add('cancel'); prog.style.display = 'block'; bar.style.width = '0';
  try {
    if (!api) {                               // plain browser: pretend
      for (let p = 0; p <= 100 && active === id; p += 5) { bar.style.width = p + '%'; await new Promise(r => setTimeout(r, 90)); }
      if (active !== id) throw 'Cancelled';
    }
    const out = api ? await api.invoke('ffmpeg_run', { id, kind, input: f.path, opts }) : f.path;
    setMsg('Saved ' + baseName(out) + '.', true, out);
  } catch (e) { setMsg(String(e) === 'Cancelled' ? 'Cancelled.' : 'Could not finish: ' + e, false); }
  finally { active = 0; btn.textContent = label; btn.classList.remove('cancel'); prog.style.display = 'none'; }
}
const wire = (label, what) => { const b = q('#tGo'); if (b) b.onclick = () => go(label, what); };

/* ---------- the tools ---------- */
const FORMATS = { 'MP4 (H.264)':{ v:true }, 'MP4 (H.265)':{ v:true }, 'MOV':{ v:true }, 'MKV':{ v:true }, 'WebM':{ v:true }, 'GIF':{ v:true, gif:true }, 'MP3 (audio only)':{}, 'WAV (audio only)':{} };
// for the estimate only; jobs.rs decides for real
const canCopy = (fmt, m) => m.hasVideo && ((fmt === 'MP4 (H.264)' && m.vcodec === 'h264' && ['aac','mp3',''].includes(m.acodec))
  || (fmt === 'MP4 (H.265)' && m.vcodec === 'hevc' && ['aac','mp3',''].includes(m.acodec)) || (fmt === 'MOV' && ['h264','hevc'].includes(m.vcodec)) || fmt === 'MKV');

const VIEWS = {
  convert() {
    const c = S.convert ||= { fmt:'MP4 (H.264)', q:'Balanced', copy:true };
    return { title:'Convert', sub:'Pick what you want out of a video or audio file.', file:'media',
      html: () => fileBar(media) +
        row('Convert to', 'Video, audio or GIF', `<select id="fmt">${Object.keys(FORMATS).map(x => `<option ${x === c.fmt ? 'selected' : ''}>${x}</option>`).join('')}</select>`) +
        row('Quality', 'Balanced is the safe choice', seg('q', ['Small','Balanced','High'], c.q)) +
        row('Skip re-encoding when possible', 'If the video inside already fits, only the wrapper changes. Instant, no quality loss.', sw('copy', c.copy)) +
        `<div class="t-est" id="est"></div>` + runBar('Convert'),
      bind() {
        const upd = () => {
          const f = FORMATS[c.fmt], same = c.copy && f.v && canCopy(c.fmt, media), fk = { Small:.12, Balanced:.22, High:.4 }[c.q], mb0 = media.size / 1048576;
          const mb = !f.v ? media.duration * (c.fmt.startsWith('WAV') ? 176 : 24) / 1024 : f.gif ? mb0 * .3 : same ? mb0 : mb0 * fk * (c.fmt.includes('H.265') ? .6 : 1);
          q('#est').innerHTML = `<span class="t-pill">Estimated size <b>${mbs(mb)}</b></span><span class="t-pill">${same ? '<b>Instant</b>, no re-encode' : 'Encoded with ffmpeg'}</span>` +
            (f.gif ? `<span class="t-pill warn">GIFs get big fast, so this one is capped at 15 s and 720 px wide</span>` : '') +
            (f.v && !media.hasVideo ? `<span class="t-pill warn">This file has no picture, so choose an audio format</span>` : '');
        };
        q('#fmt').onchange = e => { c.fmt = e.target.value; upd(); };
        q('#q').onclick = e => pick(e, v => { c.q = v; upd(); });
        q('#copy').onclick = e => { c.copy = flip(e.currentTarget); upd(); };
        upd();
        wire('Convert', () => ({ kind:'convert', f:media, opts:{ format:c.fmt, quality:c.q, copy:c.copy } }));
      } };
  },

  hdr() {
    const c = S.hdr ||= { look:'Natural', codec:'H.264' };
    return { title:'HDR to SDR', sub:'HDR clips look grey and washed out in most apps. This turns them into normal video without ruining the colours.', file:'media',
      html: () => fileBar(media) +
        `<div class="t-cmp"><div class="bad"><div class="pic"></div><label>HDR as most apps show it</label></div><div><div class="pic"></div><label>After: normal SDR</label></div></div>` +
        row('Look', 'Natural keeps colours true. Brighter lifts dark scenes. Keep detail protects bright skies.', seg('look', ['Natural','Brighter','Keep detail'], c.look)) +
        row('Save as', 'Always plain 8-bit SDR that plays everywhere', seg('codec', ['H.264','H.265'], c.codec)) +
        `<div class="t-est"><span class="t-pill">Colour <b>HDR (BT.2020) → SDR (BT.709)</b></span><span class="t-pill">Sound <b>re-saved as AAC</b></span>` +
        (media.hdr ? `<span class="t-pill"><b>${media.hdr === 'hlg' ? 'HLG' : 'HDR10 / PQ'}</b> detected</span>` : `<span class="t-pill warn">This does not look like an HDR video. Converting is harmless but not needed.</span>`) + `</div>` + runBar('Convert to SDR'),
      bind() {
        q('#look').onclick = e => pick(e, v => c.look = v);
        q('#codec').onclick = e => pick(e, v => c.codec = v);
        wire('Convert to SDR', () => ({ kind:'hdr', f:media, opts:{ look:c.look, codec:c.codec } }));
      } };
  },

  trim() {
    const d = media ? media.duration : 0;
    const c = S.trim ||= { a:0, b:d, mode:'Fast (no quality loss)' };
    return { title:'Trim / cut', sub:'Drag the two handles. Everything outside them is cut away.', file:'media',
      html: () => fileBar(media) +
        `<div class="t-pre"><img id="pre" alt="Frame at the handle you moved" hidden></div>
         <div class="t-tl"><div class="keep" id="keep"></div></div>
         <div class="t-two"><input type="range" id="a" min="0" max="${d}" step="0.1" aria-label="Start"><input type="range" id="b" min="0" max="${d}" step="0.1" aria-label="End"></div>
         <div class="t-times"><span>Start <b id="ta"></b></span><span id="tl"></span><span>End <b id="tb"></b></span></div>` +
        row('How to cut', 'Fast copies the video as it is, but may start a moment off. Exact re-encodes so the cut lands on the frame.', seg('mode', ['Fast (no quality loss)','Exact (frame accurate)'], c.mode)) +
        `<div class="t-est" id="est"></div>` + runBar('Cut and save'),
      bind() {
        const fmt = s => mmss(s) + '.' + Math.floor((s % 1) * 10);
        const showFrame = at => { clearTimeout(prevTimer); prevTimer = setTimeout(async () => {
          if (!api) return;
          try { const p = await api.invoke('preview_frame', { input: media.path, at }); const im = q('#pre'); im.src = api.src(p) + '?t=' + Date.now(); im.hidden = false; } catch (e) {} }, 220); };
        const upd = which => {
          c.a = Math.min(c.a, c.b - 0.1); c.b = Math.max(c.b, c.a + 0.1);
          q('#a').value = c.a; q('#b').value = c.b;
          q('#keep').style.left = c.a / d * 100 + '%'; q('#keep').style.right = (1 - c.b / d) * 100 + '%';
          q('#ta').textContent = fmt(c.a); q('#tb').textContent = fmt(c.b); q('#tl').textContent = 'Keeps ' + fmt(c.b - c.a);
          q('#est').innerHTML = `<span class="t-pill">New length <b>${fmt(c.b - c.a)}</b></span><span class="t-pill">About <b>${mbs(media.size / 1048576 * (c.b - c.a) / d)}</b></span>`;
          if (which) showFrame(which === 'a' ? c.a : Math.max(0, c.b - 0.1));
        };
        q('#a').oninput = e => { c.a = +e.target.value; upd('a'); };
        q('#b').oninput = e => { c.b = +e.target.value; upd('b'); };
        q('#mode').onclick = e => pick(e, v => c.mode = v);
        upd(); showFrame(c.a);
        wire('Cut and save', () => ({ kind:'trim', f:media, opts:{ start:c.a, end:c.b, exact:!c.mode.startsWith('Fast') } }));
      } };
  },

  audio() {
    const c = S.audio ||= { fmt:'MP3', br:'192 kbps', copy:false };
    const copyExt = { aac:'m4a', mp3:'mp3', opus:'opus', flac:'flac', vorbis:'ogg' }[media ? media.acodec : ''];
    return { title:'Audio extractor', sub:'Pull the sound track out of any video.', file:'media',
      html: () => fileBar(media) +
        row('Save as', '', seg('f', ['MP3','AAC (M4A)','WAV','FLAC'], c.fmt)) +
        `<div id="brRow">` + row('Quality', 'Higher is bigger and clearer', seg('br', ['128 kbps','192 kbps','320 kbps'], c.br)) + `</div>` +
        row('Just copy the sound', copyExt ? 'No quality loss. Keeps the original format.' : 'Not possible for this file&rsquo;s sound format', sw('cp', c.copy && copyExt, !copyExt)) +
        `<div class="t-est" id="est"></div>` + runBar('Extract audio'),
      bind() {
        const upd = () => {
          const lossless = c.fmt === 'WAV' || c.fmt === 'FLAC';
          q('#brRow').style.display = lossless || (c.copy && copyExt) ? 'none' : '';
          const mb = lossless ? media.duration * (c.fmt === 'WAV' ? 176 : 90) / 1024 : media.duration * parseInt(c.br) / 8 / 1024;
          q('#est').innerHTML = `<span class="t-pill">Length <b>${mmss(media.duration)}</b></span><span class="t-pill">About <b>${mbs(mb)}</b></span>` +
            (!media.hasAudio ? `<span class="t-pill warn">This file has no sound</span>` : '');
        };
        q('#f').onclick = e => pick(e, v => { c.fmt = v; upd(); });
        q('#br').onclick = e => pick(e, v => { c.br = v; upd(); });
        q('#cp').onclick = e => { c.copy = flip(e.currentTarget); upd(); };
        upd();
        wire('Extract audio', () => ({ kind:'audio', f:media, opts:{ format:c.fmt, bitrate:parseInt(c.br), copy:!!(c.copy && copyExt) } }));
      } };
  },

  size() {
    const c = S.size ||= { mb:25 };
    return { title:'Target size', sub:'Tell me the size limit. I pick the best quality that fits under it.', file:'media',
      html: () => fileBar(media) +
        row('Make it under', 'Type any size, or tap a preset', `<div style="display:flex;gap:8px;align-items:center"><input type="number" id="mb" min="1" max="5000" value="${c.mb}"><span style="color:var(--muted)">MB</span></div>`) +
        `<div class="t-chips" id="chips">${[[8,'Email 8 MB'],[10,'Discord 10 MB'],[16,'WhatsApp 16 MB'],[25,'Gmail 25 MB'],[50,'50 MB']].map(([m, l]) => `<button data-m="${m}" aria-pressed="${m === c.mb}">${l}</button>`).join('')}</div>` +
        `<div class="t-est" id="est"></div>` + runBar('Compress'),
      bind() {
        const plan = () => {
          const kbps = Math.floor(c.mb * 0.95 * 8192 / media.duration) - 128;     // 5% safety margin, 128 kbps sound
          const H = kbps > 3500 ? 0 : kbps > 1500 ? 720 : kbps > 600 ? 480 : 360;  // 0 = keep the original size
          return { kbps, H: H && H < media.h ? H : 0, label: H && H < media.h ? H + 'p' : media.h + 'p (original)' };
        };
        const upd = () => {
          const p = plan(), already = c.mb * 1048576 >= media.size;
          q('#est').innerHTML = already ? `<span class="t-pill warn">This video is already ${mbs(media.size / 1048576)}, so there is nothing to shrink.</span>`
            : `<span class="t-pill">Video <b>${Math.max(p.kbps, 0)} kbps</b></span><span class="t-pill">Picture <b>${p.label}</b></span><span class="t-pill">Sound <b>128 kbps</b></span><span class="t-pill">Result <b>about ${mbs(c.mb * .95)}</b></span>` +
              (p.kbps < 250 ? `<span class="t-pill warn">Very small for ${mmss(media.duration)}. It will look blocky.</span>` : '') + `<span class="t-pill">Two passes, so it lands just under the limit</span>`;
          dlg.querySelectorAll('#chips button').forEach(b => b.setAttribute('aria-pressed', +b.dataset.m === c.mb));
        };
        q('#mb').oninput = e => { c.mb = Math.max(1, +e.target.value || 1); upd(); };
        q('#chips').onclick = e => { const b = e.target.closest('button'); if (!b) return; c.mb = +b.dataset.m; q('#mb').value = c.mb; upd(); };
        upd();
        wire('Compress', () => ({ kind:'size', f:media, opts:{ mb:c.mb } }));
      } };
  },

  image() {
    const c = S.image ||= { fmt:'JPG', q:75, w:'1920', meta:true };
    return { title:'Image compressor', sub:'Make photos much smaller. They look the same to the eye.', file:'image',
      html: () => fileBar(photo, 'image') +
        row('Save as', 'WebP and AVIF are smallest. JPG works everywhere.', seg('f', ['JPG','WebP','AVIF','PNG'], c.fmt)) +
        `<div id="qRow">` + row('Quality', '', `<div style="display:flex;gap:10px;align-items:center;width:240px"><input type="range" id="qq" min="10" max="100" value="${c.q}" style="flex:1"><b id="qv" style="width:28px;text-align:right">${c.q}</b></div>`) + `</div>` +
        row('Longest side', '', `<select id="w">${['Original','3840','1920','1280','1080'].map(x => `<option ${x === c.w ? 'selected' : ''}>${x}</option>`).join('')}</select>`) +
        row('Remove location and camera info', 'Good before sharing online', sw('meta', c.meta)) +
        `<div class="t-est" id="est"></div>` + runBar('Compress'),
      bind() {
        const side = () => { const l = Math.max(photo.w, photo.h), t = c.w === 'Original' ? l : Math.min(+c.w, l); return t / l; };
        const upd = () => {
          const k = side(), mb0 = photo.size / 1048576, fk = { JPG:1, WebP:.72, AVIF:.55, PNG:2.6 }[c.fmt], qk = c.fmt === 'PNG' ? 1 : Math.pow(c.q / 90, 1.6) * .9;
          const out = Math.max(.02, mb0 * k * k * fk * qk);
          q('#qRow').style.display = c.fmt === 'PNG' ? 'none' : '';
          q('#est').innerHTML = `<span class="t-pill">Before <b>${mbs(mb0)}</b></span><span class="t-pill">After <b>about ${mbs(out)}</b></span><span class="t-pill">Size <b>${Math.round(photo.w * k)}×${Math.round(photo.h * k)}</b></span>`;
          q('#qv').textContent = c.q;
        };
        q('#f').onclick = e => pick(e, v => { c.fmt = v; upd(); });
        q('#qq').oninput = e => { c.q = +e.target.value; upd(); };
        q('#w').onchange = e => { c.w = e.target.value; upd(); };
        q('#meta').onclick = e => c.meta = flip(e.currentTarget);
        upd();
        wire('Compress', () => ({ kind:'image', f:photo, opts:{ format:c.fmt, quality:c.q, longest_side: c.w === 'Original' ? 0 : +c.w, remove_metadata:c.meta } }));
      } };
  },

  shot() {
    const on = k => lsGet(k) === '1';
    return { title:'Screenshot', sub:'A quiet shortcut that works from anywhere. No window to open.', file:null,
      html: () => row('Shortcut', 'Press it, then drag a box around what you want', `<span class="t-keys" id="tKeys"><span>Win</span><span>C</span></span>`) +
        row('Colour picker', 'Press it, then click any pixel to copy its colour', `<span class="t-keys" id="tPickKeys"><span>Alt</span><span>C</span></span>`) +
        row('Keep MyBrake in the tray', 'Closing the window hides MyBrake instead of quitting, so the shortcut keeps working. Quit from the tray icon.', sw('bg', lsGet('bg') !== '0')) +
        row('Start with Windows', 'Starts hidden in the tray when you sign in', sw('auto', on('auto'))) +
        `<div class="t-est"><span class="t-pill">Plain, sharp PNG by default</span><span class="t-pill">Saved in <b>Pictures\\MyBrake</b> and copied</span><span class="t-pill">Beautify, markup and blur are in the editor</span></div>` +
        `<button class="t-go" id="tShot">Take a screenshot now</button><div class="t-msg" id="tMsg"></div>`,
      bind() {
        if (api) api.invoke('shot_shortcut').then(k => { q('#tKeys').innerHTML = k.shot.split('+').map(x => `<span>${x}</span>`).join(''); if (!k.pick) q('#tPickKeys').textContent = 'Not available (another app uses Alt+C)'; }).catch(() => {});   // shows the shortcut that is really active
        q('#bg').onclick = e => { const v = flip(e.currentTarget); lsSet('bg', v ? '1' : '0'); if (api) api.invoke('set_background', { on: v }); };
        q('#auto').onclick = async e => { const b = e.currentTarget, v = flip(b); lsSet('auto', v ? '1' : '0');
          if (api) try { await api.invoke('set_autostart', { on: v }); } catch (err) { b.setAttribute('aria-checked', !v); setMsg(String(err), false); } };
        q('#tShot').onclick = () => { if (!api) return setMsg('The screenshot shortcut works in the installed app.', true); dlg.close(); setTimeout(() => api.invoke('shot_start'), 250); };
      } };
  },

  ai() {
    const block = (id, t, s) => `<div class="t-row"><div class="t"><b>${t}</b><span class="wrap">${s}</span></div><button class="lnk" data-copy="${id}">Copy</button></div><pre class="t-code" id="${id}"></pre>`;
    return { title:'Connect to AI', sub:'Then ask it things like “compress every video in this folder to under 10 MB”.', file:null,
      html: () => block('aiCodex', 'Codex', 'Paste this at the end of the file .codex\\config.toml in your user folder, then restart Codex.') +
        block('aiCode', 'Claude Code', 'Run this once in a terminal.') +
        block('aiDesk', 'Claude Desktop', 'Settings, Developer, Edit Config. Paste this in, then restart Claude. If the file already has text, add only the mcpServers part.') +
        `<div class="t-est"><span class="t-pill">Originals are never changed</span><span class="t-pill">Work is done on this PC</span><span class="t-pill">The AI sees file names and results, not your screen</span></div><div class="t-msg" id="tMsg"></div>`,
      async bind() {
        const exe = api ? await api.invoke('app_path') : 'C:\\Users\\You\\AppData\\Local\\MyBrake\\mybrake.exe', str = JSON.stringify(exe);
        if (cur !== 'ai') return;             // another tool was opened meanwhile
        q('#aiCodex').textContent = `[mcp_servers.mybrake]\ncommand = ${str}\nargs = ["--mcp"]`;
        q('#aiCode').textContent = `claude mcp add --scope user mybrake -- "${exe}" --mcp`;
        q('#aiDesk').textContent = JSON.stringify({ mcpServers: { mybrake: { command: exe, args: ['--mcp'] } } }, null, 2);
        dlg.querySelectorAll('[data-copy]').forEach(b => b.onclick = async () => {
          const text = q('#' + b.dataset.copy).textContent;
          try { if (api) await api.invoke('copy_text', { text }); else await navigator.clipboard.writeText(text); b.textContent = 'Copied'; setTimeout(() => b.textContent = 'Copy', 1500); } catch (e) { setMsg(String(e), false); }
        });
      } };
  },
};

/* ---------- show a tool ---------- */
function open(id) {
  cur = id;
  const v = VIEWS[id](), body = q('#tBody'); if (!v) return;
  q('#tNav').querySelectorAll('button').forEach(b => b.setAttribute('aria-current', b.dataset.id === id));
  const have = v.file === null || (v.file === 'media' ? media : photo);
  q('#tTitle').textContent = v.title; q('#tSub').textContent = v.sub;
  body.innerHTML = have ? v.html() : needFile(v.file);
  const p = q('#tPick'); if (p) p.onclick = async () => load(v.file, await choose(v.file));
  if (have) v.bind();
}
q('#tNav').innerHTML = TOOLS.map(t => `<button data-id="${t.id}" aria-current="false"><span class="i">${t.i}</span><span><b>${t.name}</b><small>${t.sub}</small></span></button>`).join('');
q('#tNav').onclick = e => { const b = e.target.closest('button'); if (b && !active) open(b.dataset.id); };
q('#tClose').onclick = () => { if (active && api) api.invoke('tool_cancel'); dlg.close(); };
dlg.addEventListener('close', () => { if (active && api) api.invoke('tool_cancel'); });
$('openTools').onclick = async () => {
  const it = typeof queue !== 'undefined' && queue.find(i => i.id === curId);
  if (!media && it && it.path && api) { try { media = { path: it.path, name: baseName(it.path), ...(await readInfo(it.path)) }; S = {}; } catch (e) {} }
  open(cur); dlg.showModal();
};
if (api) api.invoke('set_background', { on: lsGet('bg') !== '0' });
})();
