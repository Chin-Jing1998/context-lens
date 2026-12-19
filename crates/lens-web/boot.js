import init, * as bindings from '/lens-web.js';

const wasm = await init({ module_or_path: '/lens-web_bg.wasm' });
window.wasmBindings = bindings;
dispatchEvent(new CustomEvent('TrunkApplicationStarted', { detail: { wasm } }));
