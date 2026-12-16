// /api/icon: servers' icons, by the SHA-256 their listing names.
// GET ?h=<hash>: the PNG, kept a year (the bytes never change for a hash).
// POST (body: the PNG): a server gives its icon after a heartbeat answered
// "icon": "send". Taken only when a listed server names that hash, so
// nobody can keep other pictures here.

import * as store from "../lib/store.js";
import { fromAddress } from "../lib/listing.js";
import { readBoundedBody, readLimits } from "../lib/limits.js";
import { HASH, ICON_MOST, checkIcon, iconBlocked, iconHash } from "../lib/icons.js";

const json = (status, body, extraHeaders = {}) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json", "Cache-Control": "no-store", ...extraHeaders },
  });

// Not there (yet: a server gives it a few seconds after it lists itself).
// The edge keeps this a minute, so a missing icon isn't asked for each time.
const missing = () =>
  new Response("no such icon", {
    status: 404,
    headers: {
      "Content-Type": "text/plain",
      "Access-Control-Allow-Origin": "*",
      "Cache-Control": "public, max-age=60, s-maxage=60",
    },
  });

async function limited(request, bucket) {
  const limits = readLimits();
  const ip = fromAddress(request, limits.trustedProxy);
  if (!ip) return null;
  const rl = await store.takeToken(bucket, ip, limits.listRatePerMin, limits.listBurst);
  return rl.ok ? null : json(429, { error: "too many requests" }, { "Retry-After": String(rl.retryAfter) });
}

export async function GET(request) {
  const hash = new URL(request.url, "http://list").searchParams.get("h") ?? "";
  if (!HASH.test(hash)) return json(400, { error: "?h= an icon's SHA-256 (64 lower-case hex digits)" });
  const refused = await limited(request, "icon");
  if (refused) return refused;
  if (iconBlocked(hash)) return missing();
  const png = await store.getIcon(hash);
  if (!png) return missing();
  return new Response(png, {
    headers: {
      "Content-Type": "image/png",
      "Content-Length": String(png.length),
      "Access-Control-Allow-Origin": "*",
      // Named by its hash: these bytes are this URL's for good. A deploy
      // empties Vercel's edge, so a newly blocked icon goes with the next one.
      "Cache-Control": "public, max-age=31536000, s-maxage=31536000, immutable",
      // A picture, never a page.
      "X-Content-Type-Options": "nosniff",
      "Content-Security-Policy": "default-src 'none'; sandbox",
    },
  });
}

export async function POST(request) {
  const refused = await limited(request, "icon-up");
  if (refused) return refused;
  const png = await readBoundedBody(request, ICON_MOST, { raw: true });
  if (png === null) return json(413, { error: `an icon is at most ${ICON_MOST} bytes (16 KiB)` });
  const checked = checkIcon(png);
  if (checked.error) return json(400, { error: checked.error });
  const hash = iconHash(png);
  if (iconBlocked(hash)) return json(403, { error: "this icon is not shown on this list" });
  // Only an icon a listed server names: its heartbeat, signed, said so. A
  // heartbeat answered by another instance reaches this one within a minute.
  const named = (await store.all()).some((s) => s.icon === hash);
  if (!named) return json(409, { error: "no listed server names this icon (yet)" });
  await store.putIcon(hash, png);
  return json(200, { ok: true, icon: hash });
}
