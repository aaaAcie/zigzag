import init, { WebDesign } from "./pkg/zigzag.js";

let ready;
let current;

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
          summary: JSON.parse(next.summary()),
          preview: next.preview(),
        };
        current?.free();
        current = next;
        self.postMessage({result});
      } catch (error) {
        next.free();
        throw error;
      }
    } else {
      const bytes = current.download(data.format);
      self.postMessage({result: bytes}, [bytes.buffer]);
    }
  } catch (error) {
    self.postMessage({error: error.message || String(error)});
  }
};
