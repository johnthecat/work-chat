### Verify a download

Every file is attested by GitHub as built by this repository's release workflow from this tag. To check one before installing it (needs the [GitHub CLI](https://cli.github.com)):

```sh
gh attestation verify <file> --repo {{REPO}}
```

`SHA256SUMS` lists every file's SHA-256: `sha256sum -c SHA256SUMS --ignore-missing` (on macOS, `shasum -a 256 -c SHA256SUMS --ignore-missing`).
