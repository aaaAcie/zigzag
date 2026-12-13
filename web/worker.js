import init, {WebDesign, editor_options, trace_image} from "./pkg/zigzag.js";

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
      const next = new WebDesign(data.svg, data.name, JSON.stringify(data.edits));
      try {
        const result = {
          scene: JSON.parse(next.scene()),
          options: options ??= JSON.parse(editor_options()),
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
      const result = JSON.parse(trace_image(bytes, JSON.stringify(data.options ?? {})));
      self.postMessage({result});
    } else {
      const bytes = current.download(data.format);
      self.postMessage({result: bytes}, [bytes.buffer]);
    }
  } catch (error) {
    self.postMessage({error: error.message || String(error)});
  }
};
