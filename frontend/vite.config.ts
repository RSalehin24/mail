import { defineConfig } from 'vite';

// Two pages (R9 10.5): the dashboard (`index.html`, served by the dashboard's name) and the
// webmail (`webmail.html`, served by the webmail's name). They share the design system.
export default defineConfig({
  build: { rollupOptions: { input: { index: 'index.html', webmail: 'webmail.html' } } },
});
