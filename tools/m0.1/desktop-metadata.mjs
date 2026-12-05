import { inspectDesktopArchive, readDesktopRelease } from '../dsh/desktop-asar.mjs';

console.log(JSON.stringify(inspectDesktopArchive(process.argv[2], readDesktopRelease), null, 2));
