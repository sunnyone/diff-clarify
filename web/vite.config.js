import { defineConfig } from 'vite';

export default defineConfig({
  build: {
    lib: { entry: 'report.ts', name: 'DiffClarify', formats: ['iife'], fileName: 'report', cssFileName: 'report' },
    minify: false,
    cssMinify: false,
  },
});
