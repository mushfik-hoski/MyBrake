'use strict';
/* Tools window. Uses `$`, `api`, `queue`, `curId`, `escapeHtml` from index.html. Every job is one or more ffmpeg runs
   made by the backend (`ffmpeg_run`); the argument lists are built here and the output never overwrites a file. */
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
const outPath = (input, suffix, ext) => api ? api.invoke('out_path', { input, suffix, ext }) : Promise.resolve(input.replace(/\.[^.\\/]+$/, '') + suffix + '.' + ext);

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
/* build() -> {attempts:[passes, ...], out, duration}; the next attempt only runs if the one before failed */
async function go(label, build) {
  const btn = q('#tGo'), prog = q('#tProg'), bar = q('#tProg i');
  if (active) { if (api) api.invoke('tool_cancel'); else active = 0; return; }
  q('#tMsg').style.display = 'none';
  let job;
  try { job = await build(); } catch (e) { return setMsg(String(e.message || e), false); }
  const id = active = ++jobId;
  btn.textContent = 'Cancel'; btn.classList.add('cancel'); prog.style.display = 'block'; bar.style.width = '0';
  try {
    if (!api) {                               // plain browser: pretend
      for (let p = 0; p <= 100 && active === id; p += 5) { bar.style.width = p + '%'; await new Promise(r => setTimeout(r, 90)); }
      if (active !== id) throw 'Cancelled';
    } else {
      let err = null;
      for (const passes of job.attempts) {
        try { await api.invoke('ffmpeg_run', { id, passes, out: job.out, duration: job.duration }); err = null; break; }
        catch (e) { err = e; if (String(e) === 'Cancelled') break; }
      }
      if (err) throw err;
    }
    setMsg('Saved ' + baseName(job.out) + '.', true, job.out);
  } catch (e) { setMsg(String(e) === 'Cancelled' ? 'Cancelled.' : 'Could not finish: ' + e, false); }
  finally { active = 0; btn.textContent = label; btn.classList.remove('cancel'); prog.style.display = 'none'; }
}
const wire = (label, build) => { const b = q('#tGo'); if (b) b.onclick = () => go(label, build); };

/* ---------- the tools ---------- */
const MAP = ['-map', '0:v:0', '-map', '0:a:0?'];
const crf = { H264:{ Small:28, Balanced:23, High:18 }, H265:{ Small:30, Balanced:26, High:22 }, VP9:{ Small:38, Balanced:32, High:28 } };
const FORMATS = {
  'MP4 (H.264)':     { ext:'mp4',  v:true,  enc: c => ['-c:v','libx264','-crf',String(crf.H264[c.q]),'-preset','medium','-pix_fmt','yuv420p','-c:a','aac','-b:a','160k','-movflags','+faststart'] },
  'MP4 (H.265)':     { ext:'mp4',  v:true,  enc: c => ['-c:v','libx265','-crf',String(crf.H265[c.q]),'-preset','medium','-pix_fmt','yuv420p','-tag:v','hvc1','-c:a','aac','-b:a','160k','-movflags','+faststart'] },
  'MOV':             { ext:'mov',  v:true,  enc: c => ['-c:v','libx264','-crf',String(crf.H264[c.q]),'-preset','medium','-pix_fmt','yuv420p','-c:a','aac','-b:a','160k'] },
  'MKV':             { ext:'mkv',  v:true,  enc: c => ['-c:v','libx264','-crf',String(crf.H264[c.q]),'-preset','medium','-pix_fmt','yuv420p','-c:a','aac','-b:a','160k'] },
  'WebM':            { ext:'webm', v:true,  enc: c => ['-c:v','libvpx-vp9','-crf',String(crf.VP9[c.q]),'-b:v','0','-row-mt','1','-c:a','libopus','-b:a','128k'] },
  'GIF':             { ext:'gif',  v:true,  gif:true },
  'MP3 (audio only)':{ ext:'mp3',  v:false, enc: c => ['-vn','-map','0:a:0','-c:a','libmp3lame','-q:a',{ Small:'5', Balanced:'2', High:'0' }[c.q]] },
  'WAV (audio only)':{ ext:'wav',  v:false, enc: () => ['-vn','-map','0:a:0','-c:a','pcm_s16le'] },
};
// can the streams just be copied into the new wrapper?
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
        wire('Convert', async () => {
          const f = FORMATS[c.fmt]; if (f.v && !media.hasVideo) throw 'This file has no picture. Choose an audio format.';
          const out = await outPath(media.path, '_converted', f.ext), inp = ['-i', media.path];
          const attempts = [];
          if (c.copy && f.v && canCopy(c.fmt, media)) attempts.push([[...inp, ...MAP, '-c', 'copy', ...(c.fmt === 'MP4 (H.265)' ? ['-tag:v','hvc1'] : []), ...(f.ext === 'mp4' ? ['-movflags','+faststart'] : []), out]]);
          if (f.gif) attempts.push([[...inp, '-an', '-t', '15', '-vf', 'fps=12,scale=720:-2:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse', '-loop', '0', out]]);
          else attempts.push([[...inp, ...(f.v ? MAP : []), ...f.enc(c), out]]);
          return { attempts, out, duration: media.duration };
        });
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
        wire('Convert to SDR', async () => {
          if (!media.hasVideo) throw 'This file has no picture.';
          const tm = { 'Natural':['100','hable'], 'Brighter':['60','hable'], 'Keep detail':['100','mobius'] }[c.look];
          const vf = `zscale=t=linear:npl=${tm[0]},format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=${tm[1]}:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p`;
          const out = await outPath(media.path, '_SDR', 'mp4');
          const enc = c.codec === 'H.265' ? ['-c:v','libx265','-crf','22','-tag:v','hvc1'] : ['-c:v','libx264','-crf','18'];
          return { attempts:[[['-i', media.path, ...MAP, '-vf', vf, ...enc, '-preset','medium','-colorspace','bt709','-color_primaries','bt709','-color_trc','bt709','-c:a','aac','-b:a','192k','-movflags','+faststart', out]]], out, duration: media.duration };
        });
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
        wire('Cut and save', async () => {
          if (!media.hasVideo) throw 'This file has no picture. Use Audio extractor for sound files.';
          const fast = c.mode.startsWith('Fast'), len = c.b - c.a;
          const ext = fast ? (media.name.split('.').pop() || 'mp4').toLowerCase() : 'mp4';
          const out = await outPath(media.path, '_cut', ext), head = ['-ss', String(c.a), '-i', media.path, '-t', String(len)];
          const args = fast ? [...head, '-map','0:v:0','-map','0:a:0?','-c','copy','-avoid_negative_ts','make_zero', out]
            : [...head, ...MAP, '-c:v','libx264','-crf','18','-preset','medium','-pix_fmt','yuv420p','-c:a','aac','-b:a','192k','-movflags','+faststart', out];
          return { attempts:[[args]], out, duration: len };
        });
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
        wire('Extract audio', async () => {
          if (!media.hasAudio) throw 'This file has no sound.';
          const base = ['-i', media.path, '-vn', '-map', '0:a:0'];
          let ext, enc;
          if (c.copy && copyExt) { ext = copyExt; enc = ['-c:a', 'copy']; }
          else if (c.fmt === 'MP3') { ext = 'mp3'; enc = ['-c:a','libmp3lame','-b:a', c.br.split(' ')[0] + 'k']; }
          else if (c.fmt === 'AAC (M4A)') { ext = 'm4a'; enc = ['-c:a','aac','-b:a', c.br.split(' ')[0] + 'k']; }
          else if (c.fmt === 'WAV') { ext = 'wav'; enc = ['-c:a','pcm_s16le']; }
          else { ext = 'flac'; enc = ['-c:a','flac']; }
          const out = await outPath(media.path, '_audio', ext);
          return { attempts:[[[...base, ...enc, out]]], out, duration: media.duration };
        });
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
        wire('Compress', async () => {
          if (!media.hasVideo) throw 'This file has no picture.';
          if (c.mb * 1048576 >= media.size) throw 'This video is already smaller than that.';
          const p = plan(); if (p.kbps < 100) throw 'That size is too small for this length of video. Try a larger size.';
          const out = await outPath(media.path, `_${c.mb}MB`, 'mp4');
          const v = ['-c:v','libx264','-b:v',p.kbps + 'k','-preset','medium','-pix_fmt','yuv420p', ...(p.H ? ['-vf', `scale=-2:${p.H}`] : []), '-passlogfile', '{TMP}'];
          const one = [['-i', media.path, '-map','0:v:0', ...v, '-pass','1','-an','-f','null','NUL'],
                       ['-i', media.path, ...MAP, ...v, '-pass','2','-c:a','aac','-b:a','128k','-movflags','+faststart', out]];
          return { attempts:[one], out, duration: media.duration };
        });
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
        wire('Compress', async () => {
          const ext = { JPG:'jpg', WebP:'webp', AVIF:'avif', PNG:'png' }[c.fmt];
          const enc = { JPG:['-q:v', String(Math.round(31 - c.q / 100 * 29))], WebP:['-c:v','libwebp','-quality', String(c.q)],
                        AVIF:['-c:v','libaom-av1','-crf', String(Math.round(63 - c.q * .5)),'-cpu-used','6','-still-picture','1','-pix_fmt','yuv420p'], PNG:['-compression_level','9'] }[c.fmt];
          const vf = c.w === 'Original' ? [] : ['-vf', `scale='if(gt(iw,ih),min(${c.w},iw),-2)':'if(gt(iw,ih),-2,min(${c.w},ih))'`];
          const out = await outPath(photo.path, '_small', ext);
          return { attempts:[[['-i', photo.path, '-frames:v','1', ...vf, ...(c.meta ? ['-map_metadata','-1'] : []), ...enc, out]]], out, duration: 0 };
        });
      } };
  },

  shot() {
    const on = k => lsGet(k) === '1';
    return { title:'Screenshot', sub:'A quiet shortcut that works from anywhere. No window to open.', file:null,
      html: () => row('Shortcut', 'Press it, then drag a box around what you want', `<span class="t-keys" id="tKeys"><span>Win</span><span>C</span></span>`) +
        row('Colour picker', 'Press it, then click any pixel to copy its colour', `<span class="t-keys" id="tPick"><span>Alt</span><span>C</span></span>`) +
        row('Keep MyBrake in the tray', 'Closing the window hides MyBrake instead of quitting, so the shortcut keeps working. Quit from the tray icon.', sw('bg', lsGet('bg') !== '0')) +
        row('Start with Windows', 'Starts hidden in the tray when you sign in', sw('auto', on('auto'))) +
        `<div class="t-est"><span class="t-pill">Plain, sharp PNG by default</span><span class="t-pill">Saved in <b>Pictures\\MyBrake</b> and copied</span><span class="t-pill">Beautify, markup and blur are in the editor</span></div>` +
        `<button class="t-go" id="tShot">Take a screenshot now</button><div class="t-msg" id="tMsg"></div>`,
      bind() {
        if (api) api.invoke('shot_shortcut').then(k => { q('#tKeys').innerHTML = k.shot.split('+').map(x => `<span>${x}</span>`).join(''); if (!k.pick) q('#tPick').textContent = 'Not available (another app uses Alt+C)'; }).catch(() => {});   // shows the shortcut that is really active
        q('#bg').onclick = e => { const v = flip(e.currentTarget); lsSet('bg', v ? '1' : '0'); if (api) api.invoke('set_background', { on: v }); };
        q('#auto').onclick = async e => { const b = e.currentTarget, v = flip(b); lsSet('auto', v ? '1' : '0');
          if (api) try { await api.invoke('set_autostart', { on: v }); } catch (err) { b.setAttribute('aria-checked', !v); setMsg(String(err), false); } };
        q('#tShot').onclick = () => { if (!api) return setMsg('The screenshot shortcut works in the installed app.', true); dlg.close(); setTimeout(() => api.invoke('shot_start'), 250); };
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
window.MyBrakeTools = { open, FORMATS, canCopy };
})();
