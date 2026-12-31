// What stays on this phone. No passwords: what a page keeps is not as safe as the system's keychain. The token of
// voiceteam.ir is no password: it only opens their own servers, and the site can end it.
const KEY = "duskhope.";

export function load(name, otherwise = null) {
  try {
    return JSON.parse(localStorage.getItem(KEY + name)) ?? otherwise;
  } catch {
    return otherwise;
  }
}

export function save(name, value) {
  try {
    localStorage.setItem(KEY + name, JSON.stringify(value));
  } catch {
    // Full, or not allowed. The app works without.
  }
}
