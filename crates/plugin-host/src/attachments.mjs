import { Console } from 'node:console';
import { open } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { basename, extname, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

globalThis.console = new Console(process.stderr);
const require = createRequire(resolve(process.argv[1], 'package.json'));
const release = require('@deepseek-ai/dsh/package.json').version;
if (!['0.2.2-rc.5', '0.3.0-rc.1'].includes(release)) throw Error('incorrect DSH release');
const cordis = release === '0.3.0-rc.1' ? '4.2.0' : '4.1.0';
if (process.versions.electron !== undefined) {
  const desktop = require(resolve(process.argv[1], '../package.json'));
  if (desktop.name !== '@deepseek-ai/dsh-desktop' || desktop.version !== release
    || desktop.dshBuildCommit !== (release === '0.3.0-rc.1' ? '644b8bfaad077cfdef8e12e9a99185faddc444bc' : '3f85d888b1297107937d9bd5b853f7e733e179a4')) {
    throw Error(`The image worker requires the locked Desktop ${release} build`);
  }
}
function check(name, version = release) {
  if (require(`@deepseek-ai/${name}/package.json`).version !== version) {
    throw Error(`${name} requires ${version}`);
  }
}
function load(name, version) {
  check(name, version);
  return import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
}
check('dsh');
const abi = await load('cordis', cordis);
const context = callFrame().ctx;
let store;
let connection;
let llm;
let adapter;
let page;

function mediaType(data) {
  if (data.subarray(0, 8).equals(Buffer.from('89504e470d0a1a0a', 'hex'))) return 'image/png';
  if (data.subarray(0, 3).equals(Buffer.from('ffd8ff', 'hex'))) return 'image/jpeg';
  const header = data.toString('ascii', 0, 12);
  if (header.startsWith('GIF87a') || header.startsWith('GIF89a')) return 'image/gif';
  if (header.startsWith('RIFF') && header.slice(8) === 'WEBP') return 'image/webp';
  throw Error('unsupported image type (expected PNG, JPEG, WebP or GIF)');
}

async function readSource(file, remaining) {
  const handle = await open(file, 'r');
  try {
    const info = await handle.stat();
    const limit = Math.min(store.imageLimits.maxImageBytes, remaining);
    if (!info.isFile() || info.size <= 0) throw Error('image source must be a nonempty regular file');
    if (info.size > limit) throw Error('image exceeds the configured source byte limit');
    const data = await readExactSource(handle, info.size);
    return { data, mediaType: mediaType(data), name: basename(file) };
  } finally {
    await handle.close();
  }
}

async function readExactSource(handle, size) {
  const bytes = Buffer.allocUnsafe(size + 1);
  let length = 0;
  while (length < bytes.length) {
    const { bytesRead } = await handle.read(bytes, length, bytes.length - length, length);
    if (bytesRead === 0) break;
    length += bytesRead;
  }
  if (length !== size) throw Error('image source size changed while reading');
  return bytes.subarray(0, length);
}

async function save(paths) {
  if (paths.length > store.imageLimits.maxImagesPerMessage) throw Error('too many images in one prompt');
  let remaining = store.imageLimits.maxMessageImageBytes;
  const inputs = [];
  for (const path of paths) {
    const image = await readSource(path, remaining);
    remaining -= image.data.length;
    inputs.push(image);
  }
  return store.saveImages(inputs);
}

const imageExtensions = new Map([
  ['.png', 'image/png'], ['.jpg', 'image/jpeg'], ['.jpeg', 'image/jpeg'],
  ['.jfif', 'image/jpeg'], ['.jpe', 'image/jpeg'], ['.webp', 'image/webp'], ['.gif', 'image/gif'],
]);

async function* checkedChunks(handle, checkpoint) {
  let unchecked = 0;
  for await (const bytes of handle.createReadStream({ autoClose: false })) {
    unchecked += bytes.length;
    if (unchecked >= 1024 * 1024) {
      await checkpoint();
      unchecked = 0;
    }
    yield bytes;
  }
  await checkpoint();
}

async function stage(path, checkpoint) {
  await checkpoint();
  const kind = imageExtensions.get(extname(path).toLowerCase());
  const name = basename(path);
  const handle = await open(path, 'r');
  try {
    const info = await handle.stat();
    if (!info.isFile()) throw Error('只能添加普通文件。');
    if (!kind) {
      const data = checkedChunks(handle, checkpoint);
      return { content: { type: 'file', attachment: await store.saveFileStream({ data, name }) } };
    }
    const limits = store.imageLimits;
    if (!info.size) return { error: 'INVALID_IMAGE' };
    if (info.size > Math.min(limits.maxImageBytes, limits.maxMessageImageBytes)) return { error: 'IMAGE_TOO_LARGE' };
    const data = await readExactSource(handle, info.size);
    await checkpoint();
    const [attachment] = await store.saveImages([{ data, name, mediaType: kind }]);
    return { content: { type: 'image', attachment }, imageBudget: {
      sourceBytes: data.length, maxCount: limits.maxImagesPerMessage, maxBytes: limits.maxMessageImageBytes,
    } };
  } catch (error) {
    if (store.isAttachmentError(error)) return { error: error.code };
    throw error;
  } finally {
    await handle.close();
  }
}

function nextPage() {
  if (!page) throw Error('no pending attachment response');
  // The base64 image and JSON syntax are ASCII. Leave room for the textual handle.
  let end = Math.min(page.next + 256 * 1024, page.text.length);
  if (end < page.text.length && /[\uDC00-\uDFFF]/.test(page.text[end])) end--;
  const part = page.text.slice(page.next, end);
  const more = end < page.text.length;
  if (more) page.next = end;
  else page = undefined;
  return { part, more };
}

async function project({ model, block }) {
  const ref = block.attachment;
  if (!/^sha256:[a-f0-9]{64}$/.test(String(ref.attachmentId))) throw Error('invalid image attachment identifier');
  const route = connection.models.find(entry => entry.id === model);
  if (!route) throw Error('image projection requires a model in the locked DeepSeek catalog');
  let image = null;
  let text;
  if (!route.inputModalities?.includes('image')) {
    text = llm.textOnlyImageText(ref);
  } else if (block.offloaded === true) {
    text = llm.offloadedImageText(ref);
  } else {
    const version = await store.readImageRequest(ref, adapter.resolveRequestImageTarget(route, ref));
    text = llm.requestImageHandleText(ref, version);
    image = { mediaType: version.mediaType, bytes: version.data.byteLength, variantId: version.variantId,
      data: Buffer.from(version.data).toString('base64') };
  }
  page = { text: JSON.stringify({ text, image }), next: 0 };
  return nextPage();
}

await serveExecutor(async (operation, args, callHost) => {
  if (operation === 'hello') return { dsh: release, cordis };
  if (operation === 'attachments/open' && !store) {
    const [{ default: Attachments }, llmModule, adapterModule] = await Promise.all([
      load('dsh-attachment-local'), load('dsh-llm'), load('dsh-llm-deepseek'),
    ]);
    llm = llmModule;
    adapter = adapterModule;
    connection = adapter.resolveAdapterOptions(args.provider);
    await context.plugin(Attachments, args.store);
    store = context.get('attachments');
    if (!store) throw Error('DSH attachment store failed to activate');
    return { maxInlineBytes: connection.maxInlineRequestImageBytes, maxImages: connection.maxImagesPerRequest,
      toolLimits: { maxBytes: Math.min(store.imageLimits.maxImageBytes, store.imageLimits.maxMessageImageBytes),
        mediaTypes: store.imageLimits.mediaTypes } };
  }
  if (operation === 'response-next') return nextPage();
  if (!store || page) throw Error('attachment executor is not ready');
  if (operation === 'attachments/save') return save(args);
  if (operation === 'attachments/stage') return stage(args.path, () => callHost('attachments/checkpoint', null));
  if (operation === 'attachments/save-image') {
    try {
      return { attachment: await store.saveImage({ ...args, data: Buffer.from(args.data, 'base64') }) };
    } catch (error) {
      if (error?.name !== 'AttachmentError' || typeof error.code !== 'string') throw error;
      return { error: { name: error.name, code: error.code, message: error.message } };
    }
  }
  if (operation === 'attachments/project') return project(args);
  if (operation === 'attachments/price-images') {
    return adapter.deepSeekImageRequestPricing(connection, args.model).priceImages(args.blocks)
      .map(({ visualTokens, text }) => visualTokens + 4 + Math.ceil(text.length / 4));
  }
  throw Error('unsupported attachment operation');
}, () => context.fiber.dispose());
