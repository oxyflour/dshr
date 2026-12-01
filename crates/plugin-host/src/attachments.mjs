import { Console } from 'node:console';
import { open } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { basename, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

globalThis.console = new Console(process.stderr);
const release = '0.2.2-rc.5';
const cordis = '4.1.0';
const require = createRequire(resolve(process.argv[1], 'package.json'));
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
const { Context } = await load('cordis', cordis);
const context = new Context();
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
    const bytes = Buffer.allocUnsafe(info.size + 1);
    let length = 0;
    while (length < bytes.length) {
      const { bytesRead } = await handle.read(bytes, length, bytes.length - length, length);
      if (bytesRead === 0) break;
      length += bytesRead;
    }
    if (length !== info.size) throw Error('image source size changed while reading');
    const data = bytes.subarray(0, length);
    return { data, mediaType: mediaType(data), name: basename(file) };
  } finally {
    await handle.close();
  }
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

await serveExecutor(async (operation, args) => {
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
