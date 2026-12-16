// Drives the built app the way an AI app does (mybrake.exe --mcp) and runs every tool on real files.
// The Tools window runs the same Rust code. Usage: node tests/tools.test.js <mybrake.exe>, with ffmpeg.exe beside it.
const { spawn, execFileSync } = require('child_process');
const assert = require('assert'), crypto = require('crypto'), fs = require('fs'), os = require('os'), path = require('path');
const exe = path.resolve(process.argv[2]), ffmpeg = path.join(path.dirname(exe), 'ffmpeg.exe');
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'my brake test é ')), at = n => path.join(dir, n);
const make = (...a) => execFileSync(ffmpeg, ['-hide_banner', '-loglevel', 'error', '-nostdin', ...a], { stdio: 'inherit' });
const sha = f => crypto.createHash('sha256').update(fs.readFileSync(f)).digest('hex');
const sleep = ms => new Promise(r => setTimeout(r, ms));

function connect() {
  const p = spawn(exe, ['--mcp'], { stdio: ['pipe', 'pipe', 'inherit'] }), waiting = new Map();
  let n = 0, buf = '';
  p.stdout.setEncoding('utf8').on('data', d => {
    buf += d; const lines = buf.split('\n'); buf = lines.pop();
    for (const l of lines) { const m = JSON.parse(l); waiting.get(m.id)(m); waiting.delete(m.id); }   // anything that is not JSON fails here
  });
  const ask = (method, params) => new Promise(r => { waiting.set(++n, r); p.stdin.write(JSON.stringify({ jsonrpc: '2.0', id: n, method, params }) + '\n'); });
  const raw = async (name, args) => (await ask('tools/call', { name, arguments: args })).result;
  const call = async (name, args) => {
    let r = await raw(name, args);
    assert(!r.isError, `${name} ${JSON.stringify(args)}: ${r.content[0].text}`);
    let v = JSON.parse(r.content[0].text);
    while (v.status === 'running') { r = await raw('job_status', { job_id: v.job_id }); assert(!r.isError, r.content[0].text); v = JSON.parse(r.content[0].text); }
    return v;
  };
  const fails = async (name, args, why) => { const r = await raw(name, args); assert(r.isError && why.test(r.content[0].text), `${name} should fail: ${r.content[0].text}`); };
  return { p, ask, raw, call, fails };
}

(async () => {
  const clip = at('in.mp4'), photo = at('photo.jpg'), hdr = at('hdr.mkv'), long = at('long.mp4');
  make('-f', 'lavfi', '-i', 'testsrc2=size=640x360:rate=25:duration=6', '-f', 'lavfi', '-i', 'sine=frequency=440:duration=6', '-c:v', 'libx264', '-b:v', '4M', '-pix_fmt', 'yuv420p', '-c:a', 'aac', '-shortest', clip);
  make('-f', 'lavfi', '-i', 'testsrc2=size=2400x1800:rate=1', '-frames:v', '1', photo);
  make('-f', 'lavfi', '-i', 'testsrc2=size=640x360:rate=25:duration=3', '-vf', 'format=yuv420p10le', '-c:v', 'libx265', '-x265-params', 'colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:log-level=error', hdr);
  make('-f', 'lavfi', '-i', 'testsrc2=size=1920x1080:rate=30:duration=40', '-c:v', 'libx264', '-preset', 'ultrafast', '-pix_fmt', 'yuv420p', long);
  const before = [clip, photo, hdr, long].map(sha);

  const { p, ask, raw, call, fails } = connect();
  let started = 0;                          // the number of the last job; the app counts from 1
  const hello = (await ask('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'test', version: '1' } })).result;
  assert.equal(hello.protocolVersion, '2025-06-18');
  p.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n');
  const { tools } = (await ask('tools/list')).result;
  assert.equal(tools.length, 9);
  assert(tools.every(t => t.inputSchema.type === 'object' && t.description));
  assert((await ask('nope')).error);

  const info = async f => call('media_info', { path: f });
  let i = await info(clip);
  assert.deepEqual([i.width, i.height, i.video_codec, i.audio_codec, i.hdr], [640, 360, 'h264', 'aac', false]);
  assert.equal((await info(dir)).files_found, 4);
  assert.equal((await info(hdr)).hdr, true);

  const ok = async (name, args, check = () => true) => {
    const r = await call(name, args), v = await info(r.saved);
    assert(r.status === 'done' && fs.statSync(r.saved).size > 0 && check(v, r), `${name} ${JSON.stringify(args)} gave ${JSON.stringify({ r, v })}`);
    started = r.job_id;
    console.log('ok ', name, path.basename(r.saved), r.size_mb + ' MB');
    return r;
  };
  const near = (a, b) => Math.abs(a - b) < 0.3;
  // Convert: every format, and the instant copy
  for (const [format, codec, ext] of [['MP4 (H.264)', 'h264', '.mp4'], ['MP4 (H.265)', 'hevc', '.mp4'], ['MOV', 'h264', '.mov'], ['MKV', 'h264', '.mkv'], ['WebM', 'vp9', '.webm'], ['GIF', 'gif', '.gif']])
    await ok('convert_video', { path: clip, format, copy: false }, (v, r) => v.video_codec === codec && r.saved.endsWith(ext));
  for (const format of ['MP4 (H.264)', 'MOV', 'MKV']) await ok('convert_video', { path: clip, format }, v => v.video_codec === 'h264');
  for (const format of ['MP3 (audio only)', 'WAV (audio only)']) await ok('convert_video', { path: clip, format, quality: 'High' }, v => !v.has_video && near(v.seconds, 6));
  await fails('convert_video', { path: clip, format: 'EXE' }, /must be one of/);
  // Trim
  await ok('trim_video', { path: clip, start: 1, end: 4 }, v => v.seconds > 2 && v.seconds < 5);
  await ok('trim_video', { path: clip, start: 1, end: 4, exact: true }, v => near(v.seconds, 3));
  await fails('trim_video', { path: clip, start: 5, end: 2 }, /Nothing to keep/);
  // Audio
  for (const [format, codec] of [['MP3', 'mp3'], ['AAC (M4A)', 'aac'], ['WAV', 'pcm_s16le'], ['FLAC', 'flac']]) await ok('extract_audio', { path: clip, format }, v => v.audio_codec === codec && !v.has_video);
  await ok('extract_audio', { path: clip, copy: true }, (v, r) => r.saved.endsWith('.m4a'));
  await fails('extract_audio', { path: hdr }, /no sound/);
  // Size
  await ok('compress_to_size', { path: clip, mb: 1 }, (v, r) => r.under_limit && r.size_mb <= 1);
  await fails('compress_to_size', { path: clip, mb: 500 }, /already smaller/);
  // Picture
  for (const [format, ext] of [['JPG', '.jpg'], ['WebP', '.webp'], ['AVIF', '.avif'], ['PNG', '.png']]) await ok('compress_image', { path: photo, format, longest_side: 1280 }, (v, r) => v.width === 1280 && v.height === 960 && r.saved.endsWith(ext));
  await ok('compress_image', { path: photo, longest_side: 0 }, v => v.width === 2400);
  // HDR
  for (const look of ['Natural', 'Brighter', 'Keep detail']) for (const codec of ['H.264', 'H.265']) await ok('hdr_to_sdr', { path: hdr, look, codec }, v => v.hdr === false);
  // Bad paths
  await fails('convert_video', { path: 'in.mp4' }, /full path/);
  await fails('convert_video', { path: 'https://example.com/a.mp4' }, /full path/);
  await fails('media_info', { path: at('missing.mp4') }, /nothing at/);

  // A long job can be cancelled while it runs, and leaves nothing behind
  const files = () => fs.readdirSync(dir).filter(f => f.startsWith('long'));
  const slow = { path: long, format: 'MP4 (H.265)', quality: 'High', copy: false };
  const first = raw('convert_video', slow);
  await sleep(3000);
  assert.equal(files().length, 2, 'the job should be running');
  await call('cancel_job', { job_id: started + 1 });
  const stopped = await first;
  assert(stopped.isError && stopped.content[0].text === 'Cancelled', JSON.stringify(stopped));
  assert.deepEqual(files(), ['long.mp4']);

  // Closing the AI app stops the job too
  raw('convert_video', slow);
  await sleep(3000);
  const gone = new Promise(r => p.on('exit', r));
  p.stdin.end();
  await gone;
  assert.deepEqual(files(), ['long.mp4']);

  assert.deepEqual([clip, photo, hdr, long].map(sha), before, 'an original file was changed');
  fs.rmSync(dir, { recursive: true, force: true });
  console.log('All tools work');
})().catch(e => { console.error(e); process.exit(1); });
