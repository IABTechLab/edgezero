import { defineConfig } from 'vitepress'

// https://vitepress.dev/reference/site-config
export default defineConfig({
  title: 'EdgeZero',
  description: 'Production-ready toolkit for portable edge HTTP workloads',
  base: '/edgezero/',
  // `superpowers/` holds internal design docs (specs + plans) that are not
  // part of the published site. They sit in `docs/` so the doc tooling
  // (prettier, eslint) covers them, but VitePress should skip them: the
  // raw spec text contains literal `{{ … }}` interpolations inside inline
  // code that Vue's compiler would otherwise try to evaluate. `audits/`
  // holds internal audit records and raw local evidence, which are not
  // published either.
  srcExclude: ['superpowers/**', 'audits/**'],
  themeConfig: {
    // https://vitepress.dev/reference/default-theme-config
    nav: [
      { text: 'Home', link: '/' },
      { text: 'Guide', link: '/guide/getting-started' },
      { text: 'Adapters', link: '/guide/adapters/overview' },
      { text: 'Reference', link: '/guide/configuration' },
    ],

    sidebar: [
      {
        text: 'Introduction',
        items: [
          { text: 'What is EdgeZero?', link: '/guide/what-is-edgezero' },
          { text: 'Getting Started', link: '/guide/getting-started' },
          { text: 'Architecture', link: '/guide/architecture' },
          { text: 'Roadmap', link: '/guide/roadmap' },
        ],
      },
      {
        text: 'Core Concepts',
        items: [
          { text: 'Routing', link: '/guide/routing' },
          { text: 'Handlers & Extractors', link: '/guide/handlers' },
          { text: 'Middleware', link: '/guide/middleware' },
          { text: 'Capabilities', link: '/guide/capabilities' },
          { text: 'Streaming', link: '/guide/streaming' },
          { text: 'Outbound HTTP', link: '/guide/proxying' },
          { text: 'KV Storage', link: '/guide/kv' },
          { text: 'Conditional records', link: '/guide/kv-records' },
        ],
      },
      {
        text: 'Adapters',
        items: [
          { text: 'Overview', link: '/guide/adapters/overview' },
          { text: 'Fastly Compute', link: '/guide/adapters/fastly' },
          { text: 'Cloudflare Workers', link: '/guide/adapters/cloudflare' },
          { text: 'Fermyon Spin', link: '/guide/adapters/spin' },
          { text: 'Axum (Native)', link: '/guide/adapters/axum' },
          {
            text: 'Axum diagnostics and trusted proxies',
            link: '/guide/axum-diagnostics',
          },
          {
            text: 'Publishing Axum containers',
            link: '/guide/publishing-axum-containers',
          },
          {
            text: 'Deploying Axum containers',
            link: '/guide/deploying-axum-containers',
          },
          { text: 'Native Geo providers', link: '/guide/native-geo' },
          { text: 'Application events', link: '/guide/application-events' },
          { text: 'Native AWS stores', link: '/guide/native-aws-stores' },
          { text: 'Native celld stores', link: '/guide/native-celld-stores' },
          { text: 'DynamoDB KV', link: '/guide/dynamodb-kv' },
        ],
      },
      {
        text: 'Reference',
        items: [
          {
            text: 'Configuration (edgezero.toml)',
            link: '/guide/configuration',
          },
          { text: 'CLI Reference', link: '/guide/cli-reference' },
          { text: 'CLI Walkthrough', link: '/guide/cli-walkthrough' },
          { text: 'Developing with mise', link: '/guide/mise' },
          { text: 'mise for apps', link: '/guide/mise-apps' },
          {
            text: 'Deploying from GitHub Actions',
            link: '/guide/deploy-github-actions',
          },
          {
            text: 'Adopting Deploy Actions',
            link: '/guide/deploy-action-adoption',
          },
          {
            text: 'Manifest Store Migration',
            link: '/guide/manifest-store-migration',
          },
          {
            text: 'Blob App-Config Migration',
            link: '/guide/blob-app-config-migration',
          },
          {
            text: 'Dependency Majors Migration',
            link: '/guide/dependency-majors-migration',
          },
        ],
      },
    ],

    socialLinks: [
      { icon: 'github', link: 'https://github.com/IABTechLab/edgezero' },
    ],

    footer: {
      message: 'Released under the Apache License 2.0.',
      copyright: 'Copyright 2025-present IAB Technology Laboratory, Inc.',
    },
  },
})
