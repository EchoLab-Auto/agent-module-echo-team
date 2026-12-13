//! echo-agent.echo-team 的 Panel UI 扩展构建。
//!
//! 与 checklist 的同名配置同源（那边写着完整的"为什么"），三个要点：
//!
//! - **产物固定 `dist/index.js`**：Core 侧登记的 bundle 路径不带 hash，名字一
//!   变就失联。
//! - **共享模块 externalize**：`vue` / `@echo-agent/panel*` /
//!   `@echolab-auto/ui-frame*` 由面板的 import map 提供。两份 vue 就是两套
//!   响应式，两份 store 就是改自己的影子状态。
//! - **CSS 内联进 JS**：浏览器原生 ES 模块不支持 `import "x.css"`。

import { defineConfig } from 'vite';
import vue from '@vitejs/plugin-vue';

/** ui-frame 的全局样式：面板已全局引入，扩展再引一次就是重复。 */
const UI_FRAME_CSS = /^@echolab-auto\/ui-frame\/(dist\/)?(style|tokens|base)\.css$/;

/** 把抽出来的 CSS 注入到 JS 里（运行期追加 `<style>`）。 */
function inlineCss(): import('vite').Plugin {
  return {
    name: 'echo-panel-ui-inline-css',
    enforce: 'post',
    generateBundle(_options, bundle) {
      const styles: string[] = [];
      for (const [file, asset] of Object.entries(bundle)) {
        if (asset.type === 'asset' && file.endsWith('.css')) {
          styles.push(String(asset.source));
          delete bundle[file];
        }
      }
      if (styles.length === 0) return;
      const payload = JSON.stringify(styles.join('\n'));
      const injection =
        `\n// 扩展的样式（构建期从 SFC 抽出，运行期插进 <head>）\n` +
        `const __css = ${payload};\n` +
        `if (typeof document !== 'undefined') {\n` +
        `  const el = document.createElement('style');\n` +
        `  el.dataset.panelExtension = 'echo-agent.echo-team';\n` +
        `  el.textContent = __css;\n` +
        `  document.head.appendChild(el);\n` +
        `}\n`;
      for (const chunk of Object.values(bundle)) {
        if (chunk.type === 'chunk' && chunk.isEntry) chunk.code += injection;
      }
    },
  };
}

export default defineConfig({
  plugins: [
    // 丢掉 ui-frame 的全局样式导入（见 `UI_FRAME_CSS`）
    {
      name: 'echo-panel-ui-drop-ui-frame-css',
      enforce: 'pre',
      resolveId(source) {
        if (UI_FRAME_CSS.test(source)) return '\0ui-frame-css-dropped';
        return null;
      },
      load(id) {
        return id === '\0ui-frame-css-dropped' ? 'export {}' : null;
      },
    },
    vue(),
    inlineCss(),
  ],
  build: {
    lib: { entry: 'index.ts', formats: ['es'], fileName: () => 'index.js' },
    outDir: 'dist',
    emptyOutDir: true,
    cssCodeSplit: false,
    rollupOptions: {
      external: (id) =>
        id === 'vue' ||
        id.startsWith('@echo-agent/panel') ||
        (id.startsWith('@echolab-auto/ui-frame') && !id.includes('.css')),
    },
    sourcemap: true,
    target: 'es2022',
  },
});
