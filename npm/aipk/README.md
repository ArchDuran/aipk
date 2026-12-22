# aipk (npm)

`npx aipk <command>` runs the AIPK binary without installing it: on first use the wrapper downloads
the release archive for your platform, checks its sha256 against `checksums.json` (copied from the
release's signed `SHA256SUMS` when this package was published) and caches it in
`~/.cache/aipk/<version>/`. No dependencies, no install scripts.

    npx aipk connect template:sre-senior
    npx aipk --help

Environment: `AIPK_BIN` (use this binary), `AIPK_RELEASE_URL` (mirror: `<url>/v<version>/<asset>`),
`AIPK_CACHE` (cache directory). Other ways to install: https://aipk.dev/install.sh.
