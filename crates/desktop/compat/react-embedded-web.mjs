// Browser and byte operations used by the locked file, canvas and transcript components.
// Parsing a URL here does not give the component network access.
class Bytes extends Uint8Array {
  static alloc(size) { return new Bytes(size); }
  static from(source, encoding) {
    if (typeof source !== 'string') return new Bytes(source);
    if (encoding === 'hex') return new Bytes(source.match(/../g).map(part => parseInt(part, 16)));
    const bytes = dshrBytes(source, encoding === 'base64');
    return new Bytes(bytes.buffer, bytes.byteOffset, bytes.length);
  }
  static byteLength(text) { return dshrByteLength(text); }
  equals(other) { return this.length === other.length && this.every((value, i) => value === other[i]); }
  toString(encoding) { return dshrString(new Uint8Array(this.buffer, this.byteOffset, this.length), encoding === 'base64'); }
}
class Blob {
  constructor(parts = [], { type = '' } = {}) {
    this.type = type;
    this.parts = parts.map(part => Bytes.from(part));
    this.size = this.parts.reduce((n, part) => n + part.length, 0);
  }
  async arrayBuffer() {
    const data = new Uint8Array(this.size);
    let offset = 0;
    for (const part of this.parts) { data.set(part, offset); offset += part.length; }
    return data.buffer;
  }
}
class File extends Blob {
  constructor(parts, name, options) { super(parts, options); this.name = name; }
}
class URLSearchParams {
  constructor(values = {}) {
    this.entries = typeof values === 'string' ? JSON.parse(dshrQuery(values.replace(/^\?/, '')))
      : Array.isArray(values) ? values : Object.entries(values);
  }
  get(key) { return this.entries.find(([name]) => name === key)?.[1] ?? null; }
  has(key) { return this.entries.some(([name]) => name === key); }
  append(key, value) { this.entries.push([String(key), String(value)]); }
  set(key, value) {
    this.entries = this.entries.filter(([name]) => name !== key);
    this.append(key, value);
  }
  toString() {
    const escape = value => encodeURIComponent(value).replace(/%20/g, '+')
      .replace(/[!'()~]/g, char => '%' + char.charCodeAt(0).toString(16).toUpperCase());
    return this.entries.map(pair => pair.map(escape).join('=')).join('&');
  }
}
class URL {
  constructor(value, base) {
    Object.assign(this, JSON.parse(dshrUrl(String(value), base == null ? '' : String(base))));
    this.searchParams = new URLSearchParams(this.search);
  }
  static createObjectURL() { return 'blob:' + crypto.randomUUID(); }
  static revokeObjectURL() {}
  toString() { return this.href; }
}
Object.assign(globalThis, {
  URL, URLSearchParams, Blob, File, Buffer: Bytes,
  TextEncoder: class { encode(value = '') { return dshrBytes(String(value), false); } },
  TextDecoder: class {
    #pending;
    #atStart = true;
    constructor(label = 'utf-8', { fatal = false, ignoreBOM = false } = {}) {
      if (!['utf-8', 'utf8', 'unicode-1-1-utf-8', 'unicode11utf8', 'unicode20utf8', 'x-unicode20utf8']
        .includes(String(label).trim().toLowerCase())) throw new RangeError('Unsupported text encoding');
      this.encoding = 'utf-8';
      this.fatal = Boolean(fatal);
      this.ignoreBOM = Boolean(ignoreBOM);
    }
    decode(input = new Uint8Array(), { stream = false } = {}) {
      let bytes;
      if (ArrayBuffer.isView(input)) bytes = new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
      else if (input instanceof ArrayBuffer) bytes = new Uint8Array(input);
      else throw new TypeError('Expected a buffer or view');
      if (this.#pending) {
        const joined = new Uint8Array(this.#pending.length + bytes.length);
        joined.set(this.#pending);
        joined.set(bytes, this.#pending.length);
        bytes = joined;
        this.#pending = undefined;
      }
      const end = stream || this.fatal ? dshrUtf8End(bytes, Boolean(stream), this.fatal) : bytes.length;
      if (end < 0) {
        this.#atStart = true;
        throw new TypeError('Invalid UTF-8');
      }
      // Copy at most three bytes so a split code point cannot retain a large file.
      if (end < bytes.length) this.#pending = bytes.slice(end);
      let text = dshrString(bytes.subarray(0, end), false);
      if (this.#atStart && !this.ignoreBOM && text.startsWith('\uFEFF')) text = text.slice(1);
      this.#atStart = !stream || (this.#atStart && end === 0);
      return text;
    }
  },
});
