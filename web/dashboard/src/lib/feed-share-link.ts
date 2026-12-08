export const FEED_ACCEPT_PATH = "/feeds/accept";
const STORAGE_KEY = "noalbs-feed-share-code";

export function captureFeedShareFragment() {
  const { hash, pathname, search } = window.location;
  if (!hash) return;
  const code = new URLSearchParams(hash.slice(1)).get("code");
  if (code && /^[a-z0-9]{16}$/i.test(code)) {
    sessionStorage.setItem(STORAGE_KEY, code);
  }
  window.history.replaceState(window.history.state, "", pathname + search);
}

export function loadFeedShareCode() {
  return sessionStorage.getItem(STORAGE_KEY) ?? "";
}

export function clearFeedShareCode() {
  sessionStorage.removeItem(STORAGE_KEY);
}
