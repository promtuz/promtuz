# promtuz.dev

The website, built with [Astro](https://astro.build) into plain files.

```bash
bun install
bun run dev
bun run build
```

`bun run publish` builds the site and puts `dist/` online as a Cloudflare Worker, set up in `wrangler.jsonc`. Pushing to git publishes nothing.

- `src/pages/how-it-works/` is one template. The words of each topic are in `src/data/pages.ts`, its drawings in `src/topics/`.
- `src/board/dots.ts` draws everything made of dots.
- `src/board/share.ts` draws the pictures that chats show next to a link, while the site is built. A new page needs one there.
- `src/data/release.ts` has the addresses, sizes and checksums of the downloads. Update it with every release.

## Invite links

`/pair#<code>` and `/contact#<card>` open the app. The code stays in the part of the address after `#`, which browsers don't send, so it never reaches the server.

`public/.well-known/assetlinks.json` lets Android open those links in the app directly. Serve it as `application/json` over HTTPS with no redirect. It lists the SHA-256 of the key the app is signed with.
