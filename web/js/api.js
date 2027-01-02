// Asking VoiceTeam's site for a way into a server. The answer is a token that is good for a minute, for the bridge.
import { token } from "./account.js";
import { VERSION } from "./version.js";

const ENDPOINT = "/api/app/voice";
const SITES = ["voiceteam.ir", "www.voiceteam.ir", location.hostname];

/**
 * What somebody pasted: a whole invitation text with a link in it, the link alone, or an address.
 * → `{ server, key }`, `{ address }` or null.
 */
export function parse(text) {
  // Phones with a Persian keyboard write an IP address with its digits.
  text = text.trim().replace(/[۰-۹٠-٩]/g, (d) => d.charCodeAt(0) & 15);
  for (const [found] of text.matchAll(/https?:\/\/[^\s<>"]+/g)) {
    const url = URL.canParse(found) ? new URL(found) : null;
    const id = url && SITES.includes(url.hostname) && url.pathname.match(/^\/join\/([\w-]{1,64})\/?$/)?.[1];
    if (id) return { server: id, key: url.searchParams.get("k") ?? undefined };
  }
  const [, scheme, rest] = text.match(/^(?:(ts3server|duskhope):\/\/)?(\S+)$/i) ?? [];
  if (!rest) return null;
  let address = rest;
  if (scheme) {
    const [host, query] = rest.split("?");
    const asked = new URLSearchParams(query);
    address = asked.get("address") ?? host.replace(/\/$/, "");
    if (asked.get("port") && !address.includes(":")) address += ":" + asked.get("port");
  }
  return /^[\p{L}\p{N}.-]+\.[\p{L}\p{N}-]+(:\d{1,5})?$/u.test(address) || /^localhost(:\d{1,5})?$/.test(address) ? { address: address.toLowerCase() } : null;
}

/** → `{ url, token, id, name, kind }` or `{ error }`. */
export async function ticket({ server, key, address }, nick) {
  const response = await fetch(ENDPOINT, {
    method: "POST",
    headers: { "content-type": "application/json", "x-duskhope-client": VERSION, ...(token() && { authorization: "Bearer " + token() }) },
    body: JSON.stringify({ server, key, address, nick }),
    signal: AbortSignal.timeout(15_000),
    cache: "no-store",
  });
  const answer = await response.json().catch(() => null);
  if (typeof answer?.token === "string" && /^wss?:\/\//.test(answer.url) || typeof answer?.error === "string") return answer;
  return { error: response.status === 429 ? "slow" : "unavailable" };
}
