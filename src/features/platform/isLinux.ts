/**
 * True when this webview is running on Linux.
 *
 * WebKitGTK reports Linux in both `navigator.platform` and the user agent, so
 * checking both keeps the flag correct across desktop webview builds.
 */
export const IS_LINUX =
  typeof navigator !== "undefined" &&
  /linux/i.test(`${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`);
