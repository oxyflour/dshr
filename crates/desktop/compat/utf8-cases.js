// Shared by the native Node reference and the embedded QuickJS test.
(() => {
  const data = new TextEncoder().encode('\uFEFF中🙂文');
  const results = [];
  for (let cut = 0; cut <= data.length; cut++) {
    const decoder = new TextDecoder();
    const head = decoder.decode(new DataView(data.buffer, 0, cut), { stream: true });
    results.push(head + decoder.decode(data.subarray(cut)));
  }
  const decoder = new TextDecoder();
  results.push(decoder.decode(data.subarray(0, 4), { stream: true }) + decoder.decode());
  results.push(decoder.decode(data));
  results.push(new TextDecoder('utf8', { ignoreBOM: true }).decode(data));
  const strict = new TextDecoder('utf-8', { fatal: true });
  try { strict.decode(Uint8Array.of(255)); }
  catch (error) { results.push(error.name); }
  results.push(strict.decode(data));
  return results;
})()
