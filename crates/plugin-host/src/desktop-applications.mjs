// Only the verified absolute file selected by Core is shared with this adapter.
// Explorer expands this Windows variable while looking up file handlers.
// The executor receives SystemRoot but otherwise starts in a clean environment.
if (process.platform === 'win32' && /^[a-z]:/i.test(process.env.SystemRoot)) {
  process.env.SystemDrive = process.env.SystemRoot.slice(0, 2);
}
const native = await import(moduleUrl('dsh-native-command'));
let path;
await serveExecutor(async (operation, args, _call, signal) => {
  if (operation === 'hello') {
    path = args.path;
    return { dsh, cordis };
  }
  if (operation === 'applications') return native.nativeFileApplications(path, signal);
  if (operation === 'reveal') await native.revealNativePath(path, signal);
  else if (operation === 'open' && args === null) await native.openNativeAssociatedPath(path, signal);
  else if (operation === 'open' && typeof args === 'string') await native.openNativeFileApplication(path, args, signal);
  else throw Error('Unknown file action');
  return { opened: true };
}, () => root.fiber.dispose());
