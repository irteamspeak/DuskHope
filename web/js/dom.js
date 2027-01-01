import icons from "./icons.js";

const SVG = "http://www.w3.org/2000/svg";

/** An element. Properties starting with "on" are listeners, null ones are left out. Text is only ever text. */
export function h(tag, props = {}, ...children) {
  const [name, ...classes] = tag.split(".");
  const el = document.createElement(name || "div");
  if (classes.length) el.className = classes.join(" ");
  if (name === "button") el.type = "button";
  for (const [k, v] of Object.entries(props)) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k in el && k !== "list") el[k] = v;
    else el.setAttribute(k, v === true ? "" : v);
  }
  el.append(...children.flat().filter((c) => c !== null && c !== undefined && c !== false));
  return el;
}

const paths = new Map();

export function icon(name) {
  let made = paths.get(name);
  if (!made) {
    made = document.createElementNS(SVG, "svg");
    made.setAttribute("viewBox", "0 0 256 256");
    made.setAttribute("class", "icon");
    made.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(SVG, "path");
    path.setAttribute("d", icons[name]);
    made.append(path);
    paths.set(name, made);
  }
  return made.cloneNode(true);
}

/**
 * The site lets nothing but this policy turn text into HTML or a script (`trusted-types duskhope`). Only the two places
 * below use it, with texts of our own.
 */
const trusted = globalThis.trustedTypes?.createPolicy("duskhope", { createHTML: (s) => s, createScriptURL: (s) => s }) ?? { createHTML: (s) => s, createScriptURL: (s) => s };

export const WORKER = trusted.createScriptURL("sw.js");

/** Drawings of ours, never anything from a server. */
export function drawn(svg) {
  const holder = document.createElement("template");
  holder.innerHTML = trusted.createHTML(svg);
  return holder.content.firstElementChild;
}

export function text(el, value) {
  if (el.textContent !== value) el.textContent = value;
}

/** Makes `parent` hold one element for each of `items`, in that order, and touches only what changed. */
export function keyed(parent, items, key, make, update) {
  const had = (parent.kept ??= new Map());
  const now = new Map();
  let at = parent.firstChild;
  for (const item of items) {
    const k = key(item);
    let el = had.get(k);
    if (el) had.delete(k);
    else el = make(item);
    now.set(k, el);
    update?.(el, item);
    if (el === at) at = at.nextSibling;
    else parent.insertBefore(el, at);
  }
  for (const el of had.values()) el.remove();
  parent.kept = now;
}

// ───────────────────────── sheets that come from below ─────────────────────────

export function sheet(title, ...content) {
  const close = () => box.close();
  const box = h("dialog.sheet", { "aria-label": title, autofocus: true, tabIndex: -1 },
    h("header", {}, h("h2", {}, title), h("button.round.close", { onclick: close }, icon("x"))),
    h(".body", {}, ...content.flat().filter(Boolean)));
  box.addEventListener("click", (e) => e.target === box && close());
  box.addEventListener("close", () => box.remove());
  document.body.append(box);
  box.showModal();
  return box;
}

export function row(symbol, label, onclick, { danger, note } = {}) {
  return h("button.row" + (danger ? ".danger" : ""), { onclick }, icon(symbol), h("span.grow", {}, label), note && h("small", {}, note));
}

export function field(label, props, note) {
  const input = h("input", { autocapitalize: "off", autocomplete: "off", spellcheck: false, ...props });
  return Object.assign(h("label.field", {}, h("span", {}, label), input, note && h("small", {}, note)), { input });
}

/** One of a few. */
export function choice(label, options, chosen, onchange) {
  const name = "c" + Math.random();
  return h("fieldset.choice", {}, h("legend", {}, label), h("div", {}, options.map(([value, said]) =>
    h("label", {}, h("input", { type: "radio", name, checked: value === chosen, onchange: () => onchange(value) }), h("span", {}, said)))));
}

export function toggle(label, on, onchange) {
  const input = h("input", { type: "checkbox", checked: on, onchange: () => onchange(input.checked) });
  input.setAttribute("switch", "");
  return h("label.toggle", {}, h("span.grow", {}, label), input);
}

let toasting;
export function toast(message, onclick) {
  document.querySelector(".toast")?.remove();
  clearTimeout(toasting);
  const el = h(onclick ? "button.toast" : "div.toast", { role: "status", onclick });
  // Above an open sheet as well.
  (document.querySelector("dialog[open]:last-of-type") ?? document.body).append(el);
  el.textContent = message;
  if (!onclick) toasting = setTimeout(() => el.remove(), 5_000);
}
