const escapeXml = text => text.replace(/&/g, '&amp;').replace(/"/g, '&quot;');
const number = value => Number(value.toFixed(3));

// The drawing operations used by the hosted Client. Logical dimensions are
// expressed in CSS pixels, with the backing-store scale kept on each Canvas.
class Context2D {
  constructor(surface) {
    this.surface = surface;
    this.clearRect();
  }

  clearRect() {
    this.commands = [];
    this.labels = [];
    this.lettering = null;
    this.bounds = null;
    this.mask = null;
    this.imageOpacity = 1;
    this.source = null;
    this.surface.changed();
  }

  setTransform(scale) { this.surface.scale = scale; }
  fillStyle = '#000000';
  font = '10px monospace';
  globalAlpha = 1;
  globalCompositeOperation = 'source-over';
  textBaseline = 'alphabetic';

  beginPath() { this.circle = null; }
  arc(x, y, radius) { this.circle = { x, y, radius }; }

  extend(x, y, width, height) {
    const right = x + width;
    const bottom = y + height;
    const old = this.bounds;
    this.bounds = old ? {
      x: Math.min(x, old.x), y: Math.min(y, old.y),
      right: Math.max(right, old.right), bottom: Math.max(bottom, old.bottom),
    } : { x, y, right, bottom };
  }

  fill() {
    if (!this.circle || this.globalAlpha <= 0) return;
    const { x, y, radius } = this.circle;
    this.extend(x - radius, y - radius, radius * 2, radius * 2);
    this.commands.push(`<circle cx="${number(x)}" cy="${number(y)}" r="${number(radius)}" `
      + `fill="${escapeXml(this.fillStyle)}" opacity="${number(this.globalAlpha)}"/>`);
  }

  fontSize() { return Number(/([\d.]+)px/.exec(this.font)?.[1] ?? 10); }
  measureText(text) { return { width: text.length * this.fontSize() * 0.602 }; }

  fillText(text, x, y) {
    const size = this.fontSize();
    const baseline = this.textBaseline === 'middle' ? y + size * 0.32 : y;
    this.labels.push({ text, x: number(x), y: number(baseline), opacity: number(this.globalAlpha) });
  }

  createImageData(width, height) {
    return { width, height, data: new Uint8ClampedArray(width * height * 4) };
  }

  putImageData(image) {
    // The destination-in operation only reads the source alpha channel.
    const data = Buffer.alloc(image.width * image.height);
    for (let index = 0; index < data.length; index++) data[index] = image.data[index * 4 + 3];
    this.source = { width: image.width, height: image.height, alpha: data.toString('base64') };
  }

  getImageData() { return this.source; }

  drawImage(image, x, y, width, height) {
    if (image.pixels) {
      this.source = { data: image.pixels };
      return;
    }
    if (this.globalCompositeOperation === 'destination-in') {
      const mask = image.context.source;
      this.mask = { ...mask, x, y, displayWidth: width, displayHeight: height, opacity: this.imageOpacity };
      return;
    }
    if (this.globalAlpha <= 0 || !image.width || !image.height) return;
    this.extend(x, y, width, height);
    this.imageOpacity = this.globalAlpha;
    this.lettering = {
      x, y, width, height, sourceWidth: image.width / image.scale, sourceHeight: image.height / image.scale,
      fontSize: image.context.fontSize(), ink: image.context.fillStyle, labels: image.context.labels,
    };
  }
}

export class HostedCanvas {
  #width = 0;
  #height = 0;

  constructor(changed = () => {}) {
    this.changed = changed;
    this.scale = 1;
    this.context = new Context2D(this);
  }

  get width() { return this.#width; }
  get height() { return this.#height; }
  set width(value) { this.#width = value; this.context.clearRect(); }
  set height(value) { this.#height = value; this.context.clearRect(); }
  getContext(type) { return type === '2d' ? this.context : null; }

  frame(viewport, opacity) {
    const { bounds, commands, lettering, mask } = this.context;
    if (!bounds || !commands.length && !lettering) return null;
    const x = Math.max(0, Math.floor(bounds.x));
    const y = Math.max(0, Math.floor(bounds.y));
    const width = Math.min(Math.ceil(viewport.width), Math.ceil(bounds.right)) - x;
    const height = Math.min(Math.ceil(viewport.height), Math.ceil(bounds.bottom)) - y;
    if (width < 1 || height < 1) return null;
    const scale = viewport.scale;
    if (lettering && mask) {
      return { x, y, width, height, scale, lettering, mask: { ...mask, opacity: mask.opacity * opacity } };
    }
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${Math.ceil(width * scale)}" `
      + `height="${Math.ceil(height * scale)}" viewBox="${x} ${y} ${width} ${height}" preserveAspectRatio="none">`
      + `<g opacity="${opacity}">${commands.join('')}</g></svg>`;
    return { x, y, width, height, svg, mask };
  }
}
