# EsMetrics UI

The web interface is upstream's vmui with our names and logo. `crates/esm-app-select/esmui` has the built files, which the programs embed, so
building the programs needs none of this. Run this after a change of the patch or for a new upstream version:

```bash
tools/build_esmui.sh                         # from the sources of the version in UPSTREAM
tools/build_esmui.sh path/to/VictoriaMetrics # from other sources
```

It copies `app/vmui/packages/vmui`, applies `rebrand.patch`, runs upstream's linter, type check and tests, builds, checks the result, and
replaces the built files and their list, `crates/esm-app-select/src/esmui/files.rs`. The build runs in a container with a pinned version of
Node.js and is reproducible. The same patch fits v1.159.0 and v1.159.0-12-gdc941f10, single-node and cluster, whose sources are the same.

## What the patch changes

- Names and links in `index.html`, `manifest.json`, the title, the footer and two texts, and the names of downloaded files. The issue link
  goes to our repository. The links to the documentation stay, and so does the copyright of upstream.
- The logo: `assets/favicon.svg`, whose `fill` the setting "Favicon color" replaces, and `LogoIcon` and `LogoShortIcon`. The script
  deletes `preview.jpg`, since a text patch can't.
- The path: `getDefaultURL` finds the API from `/esmui/`, too. `getUiPath` keeps the requests for `config.json`, `timezone` and
  `custom-dashboards` at the path which the page has, `/esmui/` or `/vmui/`, since vmauth may let only one of them pass. For a server at another
  address, set in the settings, it is `/vmui/`, as this can be an official one.

Unchanged, because saved data has them: the prefix `VMUI:` in the browser's storage, and the key `vmui` in downloaded reports.

## When the patch doesn't apply

```bash
cp -r "$(tools/upstream.py home)/VictoriaMetrics/app/vmui/packages/vmui" /tmp/vmui && cd /tmp/vmui
git init -q && git add -A && git commit -qm upstream
patch -p1 < .../tools/esmui/rebrand.patch   # then fix the rejected parts by hand, and delete the *.rej and *.orig files
git add -A && git diff --cached > .../tools/esmui/rebrand.patch
```

The script prints the remaining texts which name VictoriaMetrics. Look for new ones, for new uses of the logo, and for new requests to
`/vmui/`. If upstream's `app/vmui/Dockerfile-build` has another version of Node.js, change it in the script; an unpatched build with the
right version equals upstream's `app/vmselect/vmui`.
