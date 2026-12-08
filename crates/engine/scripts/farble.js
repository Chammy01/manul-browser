((key, exceptions, internalOrigin) => {
  'use strict';

  if (location.origin === internalOrigin) return;
  const ancestors = location.ancestorOrigins;
  const host = (ancestors?.length
    ? new URL(ancestors[ancestors.length - 1]).hostname
    : location.hostname).toLowerCase().replace(/\.$/, '');
  if (!host || exceptions.includes(host)) return;

  let seed = key[0] ^ 0x811c9dc5;
  for (let i = 0; i < host.length; i++) {
    seed = Math.imul(seed ^ host.charCodeAt(i), 0x01000193);
  }
  seed ^= key[1];

  function random(index, salt) {
    let value = seed ^ Math.imul(index, 0x9e3779b9) ^ salt;
    value = Math.imul(value ^ (value >>> 16), 0x21f0aaad);
    value = Math.imul(value ^ (value >>> 15), 0x735a2d97);
    return ((value ^ (value >>> 15)) >>> 0) / 4294967296;
  }

  const apply = Reflect.apply;
  const nativeSource = Function.prototype.toString;
  const sources = new WeakMap();

  function patch(object, name, invoke, getter = false) {
    const descriptor = object && Object.getOwnPropertyDescriptor(object, name);
    const field = getter ? 'get' : 'value';
    const original = descriptor?.[field];
    if (typeof original !== 'function' || !descriptor.configurable) return;
    const wrapped = new Proxy(original, {
      apply: (fn, receiver, args) => invoke(fn, receiver, args),
    });
    sources.set(wrapped, apply(nativeSource, original, []));
    Object.defineProperty(object, name, { ...descriptor, [field]: wrapped });
  }

  patch(Function.prototype, 'toString', (fn, receiver, args) =>
    sources.get(receiver) ?? apply(fn, receiver, args));

  function perturbPixels(values, start, count, channels, salt) {
    for (let i = 0; i < count; i++) {
      const offset = start + i;
      if (channels === 4 && i % channels === 3) continue;
      if (random(i, salt) < 0.02) {
        if (values instanceof Float32Array) values[offset] += 0.000001;
        else values[offset] ^= 1;
      }
    }
  }

  for (const Context of [window.CanvasRenderingContext2D, window.OffscreenCanvasRenderingContext2D]) {
    patch(Context?.prototype, 'getImageData', (fn, receiver, args) => {
      const image = apply(fn, receiver, args);
      perturbPixels(image.data, 0, image.data.length, 4, 17);
      return image;
    });
  }

  const getImageData = CanvasRenderingContext2D.prototype.getImageData;
  const putImageData = CanvasRenderingContext2D.prototype.putImageData;
  const drawImage = CanvasRenderingContext2D.prototype.drawImage;
  const getContext = HTMLCanvasElement.prototype.getContext;
  const widthOf = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, 'width').get;
  const heightOf = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, 'height').get;
  const createElement = Document.prototype.createElement;

  function copyCanvas(canvas, width, height) {
    if (!width || !height) return null;
    const copy = apply(createElement, document, ['canvas']);
    copy.width = width;
    copy.height = height;
    const context = apply(getContext, copy, ['2d']);
    if (!context) return null;
    apply(drawImage, context, [canvas, 0, 0]);
    const image = apply(getImageData, context, [0, 0, width, height]);
    apply(putImageData, context, [image, 0, 0]);
    return copy;
  }

  for (const name of ['toDataURL', 'toBlob']) {
    patch(HTMLCanvasElement.prototype, name, (fn, receiver, args) => {
      const width = apply(widthOf, receiver, []);
      const height = apply(heightOf, receiver, []);
      // Let native encoding preserve the callback and tainted canvas errors.
      if (name === 'toBlob' && typeof args[0] !== 'function') return apply(fn, receiver, args);
      return apply(fn, copyCanvas(receiver, width, height) ?? receiver, args);
    });
  }

  if (window.OffscreenCanvas) {
    const proto = OffscreenCanvas.prototype;
    const offscreenWidth = Object.getOwnPropertyDescriptor(proto, 'width').get;
    const offscreenHeight = Object.getOwnPropertyDescriptor(proto, 'height').get;
    const offscreenContext = proto.getContext;
    patch(proto, 'convertToBlob', async (fn, receiver, args) => {
      const width = apply(offscreenWidth, receiver, []);
      const height = apply(offscreenHeight, receiver, []);
      const copy = copyCanvas(receiver, width, height);
      if (!copy) return apply(fn, receiver, args);
      const target = new OffscreenCanvas(width, height);
      const context = apply(offscreenContext, target, ['2d']);
      if (!context) return apply(fn, receiver, args);
      context.drawImage(copy, 0, 0);
      return apply(fn, target, args);
    });
  }

  for (const Context of [window.WebGLRenderingContext, window.WebGL2RenderingContext]) {
    patch(Context?.prototype, 'getParameter', (fn, receiver, args) => {
      const value = apply(fn, receiver, args);
      if (value !== null && Number(args[0]) === 0x9245) return 'Google Inc.';
      if (value !== null && Number(args[0]) === 0x9246) return 'ANGLE (Generic Renderer)';
      return value;
    });
    patch(Context?.prototype, 'readPixels', (fn, receiver, args) => {
      const result = apply(fn, receiver, args);
      const [, , width, height, format, type, pixels, offset = 0] = args;
      const channels = ({ 0x1903: 1, 0x1906: 1, 0x1907: 3, 0x1908: 4, 0x8227: 2 })[format];
      if (channels && ArrayBuffer.isView(pixels) &&
          (type === 0x1401 || type === 0x1406) &&
          Number.isInteger(offset) && width > 0 && height > 0) {
        const count = width * height * channels;
        if (offset + count <= pixels.length) perturbPixels(pixels, offset, count, channels, 29);
      }
      return result;
    });
  }

  if (window.AudioBuffer) {
    const noisy = new WeakSet();
    const getChannelData = AudioBuffer.prototype.getChannelData;
    function channel(fn, receiver, args) {
      const samples = apply(fn, receiver, args);
      if (!noisy.has(samples)) {
        noisy.add(samples);
        for (let i = 0; i < samples.length; i++) {
          samples[i] += (random(i, 43) - 0.5) * 0.0000002;
        }
      }
      return samples;
    }

    patch(AudioBuffer.prototype, 'getChannelData', channel);
    patch(AudioBuffer.prototype, 'copyFromChannel', (fn, receiver, args) => {
      if (args.length >= 2 && args[0] instanceof Float32Array) {
        channel(getChannelData, receiver, [args[1]]);
      }
      return apply(fn, receiver, args);
    });
  }

  for (const name of ['getFloatFrequencyData', 'getByteFrequencyData']) {
    patch(window.AnalyserNode?.prototype, name, (fn, receiver, args) => {
      const result = apply(fn, receiver, args);
      const values = args[0];
      for (let i = 0, n = Math.min(values.length, receiver.frequencyBinCount); i < n; i++) {
        if (name === 'getFloatFrequencyData') values[i] += (random(i, 61) - 0.5) * 0.00002;
        else if (values[i] && random(i, 67) < 0.02) values[i] ^= 1;
      }
      return result;
    });
  }

  const navigatorPrototype = Navigator.prototype;
  patch(navigatorPrototype, 'hardwareConcurrency', (fn, receiver, args) => {
    const real = apply(fn, receiver, args);
    return real < 2 ? real : 2 + Math.floor(random(0, 71) * (real - 1));
  }, true);
  patch(navigatorPrototype, 'deviceMemory', (fn, receiver, args) => {
    const real = apply(fn, receiver, args);
    const options = [0.25, 0.5, 1, 2, 4, 8, 16, 32].filter(value => value <= real);
    return options[Math.floor(random(0, 73) * options.length)] ?? real;
  }, true);

  // Use WebIDL-shaped arrays with empty entries and stable identity.
  for (const [name, prototype] of [
    ['plugins', window.PluginArray?.prototype],
    ['mimeTypes', window.MimeTypeArray?.prototype],
  ]) {
    if (!prototype) continue;
    const empty = Object.create(prototype, { length: { value: 0 } });
    for (const member of ['item', 'namedItem', 'refresh']) {
      if (!prototype[member]) continue;
      patch(prototype, member, (fn, receiver, args) =>
        receiver === empty ? (member === 'refresh' ? undefined : null) : apply(fn, receiver, args));
    }
    const iterator = prototype[Symbol.iterator];
    if (iterator) {
      patch(prototype, Symbol.iterator, (fn, receiver, args) =>
        receiver === empty ? [][Symbol.iterator]() : apply(fn, receiver, args));
    }
    patch(navigatorPrototype, name, (fn, receiver, args) => {
      apply(fn, receiver, args);
      return empty;
    }, true);
  }
})
