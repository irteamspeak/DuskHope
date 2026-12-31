// The texts are English in the code, the Persian ones are the native app's: see tools/gen.py.
import { load } from "./store.js";

let table = {};
export let lang = "en";

export async function setLanguage() {
  const wanted = load("settings", {}).lang ?? "system";
  lang = wanted === "system" ? (navigator.language.startsWith("fa") ? "fa" : "en") : wanted;
  table = lang === "fa" ? (await import("./fa.js")).default : {};
  document.documentElement.lang = lang;
  document.documentElement.dir = lang === "fa" ? "rtl" : "ltr";
}

export function tr(text, ...with_) {
  let i = 0;
  return (table[text] ?? text).replaceAll("{}", () => with_[i++] ?? "");
}
