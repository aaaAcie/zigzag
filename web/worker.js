import init, * as wasm from "./pkg/zigzag.js";

let ready;
let current;
let options;

self.onmessage = async ({data}) => {
  try {
    ready ??= init().catch(error => {
      ready = undefined;
      throw error;
    });
    await ready;
    if (data.action === "plan") {
      const next = new wasm.WebDesign(data.svg, data.name, JSON.stringify(data.edits));
      try {
        const result = {
          scene: JSON.parse(next.scene()),
          options: options ??= JSON.parse(wasm.editor_options()),
        };
        current?.free();
        current = next;
        self.postMessage({result});
      } catch (error) {
        next.free();
        throw error;
      }
    } else if (data.action === "trace") {
      const bytes = data.bytes instanceof Uint8Array ? data.bytes : new Uint8Array(data.bytes);
      const textureBytes = data.textureBytes?.length
        ? (data.textureBytes instanceof Uint8Array ? data.textureBytes : new Uint8Array(data.textureBytes))
        : undefined;
      const optionsJson = JSON.stringify(data.options ?? {});
      const rawJson = wasm.trace_image_with_texture
        ? wasm.trace_image_with_texture(bytes, textureBytes, optionsJson)
        : wasm.trace_image(bytes, optionsJson);
      const result = JSON.parse(rawJson);
      self.postMessage({result});
    } else {
      const bytes = current.download(data.format);
      self.postMessage({result: bytes}, [bytes.buffer]);
    }
  } catch (error) {
    self.postMessage({error: error.message || String(error)});
  }
};
