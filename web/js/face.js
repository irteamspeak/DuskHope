// The faces of the native app: `paint_face` in theme.rs for people, avatar.rs for servers.
import { drawn } from "./dom.js";
import parts from "./parts.js";

const bytes = new TextEncoder();

export function features(name) {
  const hash = bytes.encode(name).reduce((h, b) => (Math.imul(h, 33) ^ b) >>> 0, 5381);
  const h = Math.imul(hash, 0x9e3779b1) >>> 0;
  return { apart: 8 + ((h >>> 28) & 3), eyes: 22 + ((h >>> 24) & 3), mouth: 5 + ((h >>> 20) & 3) };
}

/** All three looks are in it, and `data-voice` (off, quiet or talk) says which one is seen: CSS does the rest. */
export function person(name) {
  const { apart, eyes, mouth } = features(name);
  const eye = (x) => `<rect x="${x - 2.5}" y="${eyes + 1.5 - 4}" width="5" height="8" rx="2.5"/>`;
  return drawn(`<svg class="face" viewBox="0 0 58 58" aria-hidden="true"><circle class="skin" cx="29" cy="29" r="29"/><g class="ink"><g class="awake">${eye(29 - apart)}${eye(29 + apart)}</g><path class="smile" d="M${29 - mouth} 36q${mouth} 5 ${mouth * 2} 0"/><path class="mouth" d="M20.5 34h17a8.5 9.5 0 0 1-17 0z"/><g class="asleep"><rect x="14.5" y="23.5" width="11" height="5" rx="2.5"/><rect x="32.5" y="23.5" width="11" height="5" rx="2.5"/><rect x="23.5" y="37.5" width="11" height="3" rx="1.5"/></g></g></svg>`);
}

/** Our own, that looks over the edge of the home screen. */
export function own() {
  return drawn(`<svg class="own" viewBox="0 0 58 58" aria-hidden="true"><circle fill="#fff" cx="29" cy="29" r="29"/><g fill="#1d1210"><g class="blink"><rect x="18.8" y="16.7" width="4.4" height="7.9" rx="2.2"/><rect x="34.8" y="16.7" width="4.4" height="7.9" rx="2.2"/></g></g><path d="M23 29q6 5 12 0" fill="none" stroke="#1d1210" stroke-width="2.6" stroke-linecap="round"/></svg>`);
}

export function logo() {
  const bars = [[6, 9, 14], [11, 12, 19], [16, 16, 24], [21, 11, 19], [26, 7, 14]];
  return drawn(`<svg class="logo" viewBox="0 0 32 32" aria-hidden="true"><path d="${bars.map(([x, a, b]) => `M${x} ${a}V${b}`).join("")}" fill="none" stroke="currentColor" stroke-width="3.6" stroke-linecap="round"/></svg>`);
}

/** The numbers `dice` of avatar.rs gives for this text. */
function dice(text) {
  let h = [...text].reduce((h, c) => Math.imul(h ^ c.codePointAt(0), 16_777_619) >>> 0, 2_166_136_261);
  return (n) => {
    h = (h + 0x6d2b79f5) >>> 0;
    let x = Math.imul(h ^ (h >>> 15), h | 1);
    x ^= x + Math.imul(x ^ (x >>> 7), x | 61);
    return ((x ^ (x >>> 14)) >>> 0) % n;
  };
}

/** Which one of every part a name gets, in the order of the code that avatar.rs and the website have for it. */
export function chosen(name) {
  const d = dice(name);
  const body = d(11), background = d(7), pose = d(7);
  const shape = [0, 0, 0, 0, 0, 1, 1, 1, 2, 3][d(10)];
  const pattern = d(8) > 0 ? 0 : [1, 3][d(2)];
  const eyes = [0, 0, 0, 0, 1, 1, 2, 3, 4][d(9)];
  const mouth = [0, 0, 0, 0, 1, 2, 2, 5, 8][d(9)];
  const top = d(6) > 0 ? 0 : [1, 2, 3, 6][d(4)];
  const accent = d(8);
  const extra = d(7) > 0 ? 0 : [1, 5][d(2)];
  return [shape, body, background, pattern, eyes, mouth, top, accent, extra, pose];
}

/** The face that a server without a picture has, the same one as in the app and on the website. */
export function server(name) {
  const [shape, body, background, pattern, eyes, mouth, top, accent, extra, pose] = chosen(name);
  const [lean, aside, down] = parts.POSE[pose];
  const how = top ? `translate(${2.7 + aside * 0.6} ${9 + down * 0.4}) rotate(${lean * 0.45} 18 18) scale(.85)` : `translate(${aside * 2 - 0.4} ${5 + down * 2}) rotate(${lean} 18 18) scale(1.02)`;
  const face = `translate(${aside} ${top ? 4 + down * 0.4 : down}) rotate(${lean / 3} 18 18)`;
  return drawn(`<svg class="server-face" viewBox="0 0 36 36" aria-hidden="true"><rect width="36" height="36" fill="${parts.BACKGROUND[background]}"/><g transform="${how}"><g fill="$a">${parts.TOP[top]}</g><g fill="$b">${parts.SHAPE[shape]}</g></g><g transform="${face}" fill="$w">${parts.PATTERN[pattern]}${parts.EYES[eyes]}${parts.MOUTH[mouth]}${parts.EXTRA[extra]}</g></svg>`
    .replaceAll("$line", 'fill="none" stroke="$w" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"').replaceAll("$a", parts.ACCENT[accent]).replaceAll("$b", parts.BODY[body]).replaceAll("$w", "#fff").replaceAll("$k", "#17171c"));
}
