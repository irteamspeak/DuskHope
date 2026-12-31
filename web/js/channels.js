// The channels of a server, in the order in which they are shown. No drawing here.

/** TeamSpeak names the one above, so the order is a chain. → `[{ ...channel, depth, children, people }]` */
export function arrange(channels, clients) {
  const inside = new Map();
  for (const c of channels) inside.set(c.parent, [...(inside.get(c.parent) ?? []), c]);
  const people = new Map();
  for (const p of clients) people.set(p.channel, [...(people.get(p.channel) ?? []), p]);
  const list = [], seen = new Set();
  const add = (parent, depth) => {
    const waiting = new Map((inside.get(parent) ?? []).map((c) => [c.id, c]));
    const after = new Map();
    for (const c of waiting.values()) after.set(c.order, [...(after.get(c.order) ?? []), c]);
    const place = (c) => {
      if (!waiting.delete(c.id) || seen.has(c.id)) return;
      seen.add(c.id);
      const at = { ...c, depth, people: people.get(c.id) ?? [], total: 0, children: false };
      list.push(at);
      const from = list.length;
      add(c.id, depth + 1);
      at.children = list.length > from;
      at.total = at.people.length + list.slice(from).reduce((n, x) => n + x.people.length, 0);
      chain(c.id);
    };
    const chain = (id) => (after.get(id) ?? []).forEach(place);
    chain(0);
    // While they still arrive, the one above may be missing.
    [...waiting.values()].forEach(place);
  };
  add(0, 0);
  return list;
}

/** TeamSpeak admins build headings out of channels with names like `[cspacer1]Gaming`. → null, "" (a line) or the text */
export function heading({ name, depth }) {
  const [, align, text] = (depth === 0 && name.match(/^\[([^\]]*?)spacer[^\]]*\](.*)$/s)) || [];
  if (align === undefined || !["", "l", "c", "r", "*"].includes(align)) return null;
  return align === "*" || !/[\p{L}\p{N}]/u.test(text) ? "" : { text: text.trim(), align: align || "l" };
}

/** Those to be seen, without what is inside folded ones. */
export function visible(list, { folded, hideEmpty, here }) {
  const out = [];
  let skip = Infinity;
  for (const c of list) {
    if (c.depth > skip) continue;
    skip = Infinity;
    if (folded.includes(c.id)) skip = c.depth;
    if (hideEmpty && !c.total) continue;
    // Ours is above already.
    if (c.id === here && !c.children) continue;
    out.push(c);
  }
  return out;
}

/** Where a channel can go in what `arrange` gave: not into itself, and with what is inside it no deeper than `most`. */
export function places(all, id, most) {
  const at = all.findIndex((c) => c.id === id);
  let end = at, below = 0;
  if (at >= 0) while (++end < all.length && all[end].depth > all[at].depth) below = Math.max(below, all[end].depth - all[at].depth);
  return all.filter((c, i) => (at < 0 || i < at || i >= end) && c.depth + 1 + below <= most);
}
