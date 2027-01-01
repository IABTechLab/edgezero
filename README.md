# EdgeZero

Production-ready toolkit for portable edge HTTP workloads. Write once, deploy to Fastly Compute, Cloudflare Workers, Fermyon Spin, or native Axum servers.

## Quick Start

```bash
# Install the CLI
cargo install --path crates/edgezero-cli

# Create a new project
edgezero new my-app
cd my-app

# Run it locally on the Axum adapter
edgezero serve --adapter axum

# Test it
curl http://127.0.0.1:8787/
```

## Documentation

Full documentation is available at **[iabtechlab.github.io/edgezero](https://iabtechlab.github.io/edgezero/)**.

- [Getting Started](https://iabtechlab.github.io/edgezero/guide/getting-started) - Project setup and first steps
- [Architecture](https://iabtechlab.github.io/edgezero/guide/architecture) - How EdgeZero works
- [Configuration](https://iabtechlab.github.io/edgezero/guide/configuration) - `edgezero.toml` reference
- [Outbound HTTP](https://iabtechlab.github.io/edgezero/guide/proxying) - Portable requests, limits, deadlines, and batching
- [Capabilities](https://iabtechlab.github.io/edgezero/guide/capabilities) - Exact adapter support matrix and deployment caveats
- [CLI Reference](https://iabtechlab.github.io/edgezero/guide/cli-reference) - All CLI commands
- [Blob App-Config Migration](https://iabtechlab.github.io/edgezero/guide/blob-app-config-migration) - Typed `AppConfig<C>` extractor + `config push` / `config diff` workflow

## Supported Platforms

| Platform           | Target                   | Status  |
| ------------------ | ------------------------ | ------- |
| Fastly Compute     | `wasm32-wasip1`          | Stable  |
| Cloudflare Workers | `wasm32-unknown-unknown` | Stable  |
| Fermyon Spin       | `wasm32-wasip2`          | Preview |
| Axum (Native)      | Host                     | Stable  |

## License

Apache License 2.0 - see [LICENSE](LICENSE) for details.

**Disclaimer**

THE STANDARDS, THE SPECIFICATIONS, THE MEASUREMENT GUIDELINES, AND ANY OTHER MATERIALS OR SERVICES PROVIDED TO OR USED BY YOU HEREUNDER (THE "PRODUCTS AND SERVICES") ARE PROVIDED "AS IS" AND "AS AVAILABLE," AND IAB TECHNOLOGY LABORATORY, INC. ("TECH LAB") MAKES NO WARRANTY WITH RESPECT TO THE SAME AND HEREBY DISCLAIMS ANY AND ALL EXPRESS, IMPLIED, OR STATUTORY WARRANTIES, INCLUDING, WITHOUT LIMITATION, ANY WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE, AVAILABILITY, ERROR-FREE OR UNINTERRUPTED OPERATION, AND ANY WARRANTIES ARISING FROM A COURSE OF DEALING, COURSE OF PERFORMANCE, OR USAGE OF TRADE. TO THE EXTENT THAT TECH LAB MAY NOT AS A MATTER OF APPLICABLE LAW DISCLAIM ANY IMPLIED WARRANTY, THE SCOPE AND DURATION OF SUCH WARRANTY WILL BE THE MINIMUM PERMITTED UNDER SUCH LAW. THE PRODUCTS AND SERVICES DO NOT CONSTITUTE BUSINESS OR LEGAL ADVICE. TECH LAB DOES NOT WARRANT THAT THE PRODUCTS AND SERVICES PROVIDED TO OR USED BY YOU HEREUNDER SHALL CAUSE YOU AND/OR YOUR PRODUCTS OR SERVICES TO BE IN COMPLIANCE WITH ANY APPLICABLE LAWS, REGULATIONS, OR SELF-REGULATORY FRAMEWORKS, AND YOU ARE SOLELY RESPONSIBLE FOR COMPLIANCE WITH THE SAME, INCLUDING, BUT NOT LIMITED TO, DATA PROTECTION LAWS, SUCH AS THE PERSONAL INFORMATION PROTECTION AND ELECTRONIC DOCUMENTS ACT (CANADA), THE DATA PROTECTION DIRECTIVE (EU), THE E-PRIVACY DIRECTIVE (EU), THE GENERAL DATA PROTECTION REGULATION (EU), AND THE E-PRIVACY REGULATION (EU) AS AND WHEN THEY BECOME EFFECTIVE
