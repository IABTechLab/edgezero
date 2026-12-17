// ESLint for the repository's JavaScript outside the docs site, run by
// `mise run lint:js`. The docs site has its own config (docs/eslint.config.js).
// ESLint and its rules come from docs/node_modules, so both runs use the
// versions pinned in docs/package-lock.json.
const { default: js } = await import(
  new URL('./docs/node_modules/@eslint/js/src/index.js', import.meta.url)
)

const globals = Object.fromEntries(
  [
    'process',
    'console',
    'Buffer',
    'URL',
    'URLSearchParams',
    'setTimeout',
    'clearTimeout',
    'setInterval',
    'clearInterval',
    'setImmediate',
    'queueMicrotask',
    'structuredClone',
    'fetch',
    'Response',
    'Request',
    'Headers',
    'AbortController',
    'AbortSignal',
    'TextEncoder',
    'TextDecoder',
    'crypto',
    'performance',
    'globalThis',
    'ReadableStream',
    'WritableStream',
    'TransformStream',
    'WebAssembly',
    'addEventListener',
    'caches',
    'navigator',
    'atob',
    'btoa',
    'Blob',
    'FormData',
    'File',
    'EventTarget',
    'Event',
    'DOMException',
    'WebSocket',
    'MessageChannel',
    'CompressionStream',
    'DecompressionStream',
  ].map((name) => [name, 'readonly'])
)

export default [
  { ignores: ['**/node_modules/**', '**/target/**', 'docs/**'] },
  {
    files: ['**/*.js', '**/*.mjs'],
    ...js.configs.recommended,
    languageOptions: { ecmaVersion: 'latest', sourceType: 'module', globals },
  },
  {
    // Function bodies the Cloudflare tests run with `new Function('wire', ...)`.
    files: ['crates/edgezero-adapter-cloudflare/tests/*_runtime.js'],
    languageOptions: {
      sourceType: 'script',
      parserOptions: { ecmaFeatures: { globalReturn: true } },
      globals: { wire: 'readonly' },
    },
  },
]
