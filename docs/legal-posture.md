# Legal posture

This is project policy, not legal advice. It exists so seepd stays useful,
open source, and boring to lawyers.

## Principles

1. **seepd is a transport and transcoding tool.** It moves and compresses
   content between two machines owned by the same person. Like `rsync`,
   `ffmpeg`, or Syncthing, it has no opinion about content.
2. **Personal use, own access.** seepd is built for content the user already
   has the right to access: their own media server, public feeds, public
   domain archives, their own files.
3. **No hosted service, no sharing.** The project runs no servers and offers
   no way to share content between users.

## The project will NOT ship

- Any code that circumvents DRM, encryption, signatures, or other technical
  access controls (e.g. code that decrypts protected streams or defeats
  platform anti-download measures).
- Modules that scrape a specific commercial platform in violation of its
  terms of service.
- Bundled copies of third-party downloaders.
- Tests, fixtures, examples, or screenshots that reference copyrighted
  works (no real video IDs, film titles, or song names). Use public domain
  or self-made test media only.
- Company names, logos, or trade dress in the project name, logo, or UI
  branding. Integrations are described factually ("works with your Jellyfin
  server"), never implying endorsement.

## How platform-specific integrations work instead

- **Built-in modules** talk only to (a) servers the user runs and
  authenticates to with their own credentials, through documented APIs, or
  (b) open standards like RSS/Atom/OPML. Today: `plex`, `jellyfin`, and
  `tubearchivist` are (a); `podcast` is (b); `folder` reads the user's own
  disk. The `tubearchivist` module is read-only: it moves files that app
  already archived and never asks it to download anything.
- **External modules** use the exec protocol (see [design.md](design.md#5-modules)).
  They are separate programs, in separate repositories, maintained and
  installed by whoever chooses to. The core repo does not host, link to, or
  recommend modules that conflict with this policy.

## Contributor rules

- Pull requests that add a module must state which category above it falls
  into and which API/standard it uses.
- Maintainers will close PRs that conflict with this document, even if
  technically good.

## Takedown / complaints

If you believe something in this repository infringes your rights, open an
issue or contact the maintainers via the address in the repository profile.
We will respond promptly and in good faith.
