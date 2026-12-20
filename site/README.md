# Scry website

The landing page for Scry. Plain HTML and CSS with one small script (`main.js`, the vim demo). No build step. The editor, terminal, diff and picker are built in HTML, not screenshots.

```
site/
  index.html   the landing page
  docs.html    the user documentation (one page, contents on the left)
  style.css    styles (light and dark follow the system)
  main.js      animated vim demo; the page works without it
  assets/      app icon and the Open Graph image
```

## Preview

```sh
python3 -m http.server -d site 8000   # then open http://localhost:8000
```

## Update the assets

```sh
swift scripts/make-icon.swift /tmp/icon.png && sips -Z 256 /tmp/icon.png --out site/assets/icon.png
sips -Z 1200 docs/split-terminal.png --out site/assets/og.png
```

## Deploy

`.github/workflows/pages.yml` publishes `site/` to GitHub Pages on every push to `main` that touches
it (or by hand from the Actions tab). Turn it on once in **Settings → Pages → Source: GitHub
Actions**; the site is then at `https://mofiqul.github.io/scry/`.

Any other static host works too (Cloudflare Pages, Netlify): set the output directory to `site` and
leave the build command empty.

The download buttons point to `https://github.com/Mofiqul/scry/releases/latest`. Attach the macOS
`.dmg` and the Linux `scry-server` to a GitHub release for them to work.
