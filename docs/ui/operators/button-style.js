const BUTTON_STYLE_KEY = 'ha.buttonStyle';
const BUTTON_STYLES = Object.freeze(['flat', 'raised']);

export function readButtonStyle() {
  try {
    const saved = window.localStorage.getItem(BUTTON_STYLE_KEY);
    return BUTTON_STYLES.includes(saved) ? saved : 'flat';
  } catch {
    return 'flat';
  }
}

export function applyButtonStyle(style = readButtonStyle()) {
  const resolved = BUTTON_STYLES.includes(style) ? style : 'flat';
  document.documentElement.setAttribute('data-button-style', resolved);
  return resolved;
}

export function saveButtonStyle(style) {
  if (!BUTTON_STYLES.includes(style)) throw new TypeError(`Unknown button style: ${style}`);
  window.localStorage.setItem(BUTTON_STYLE_KEY, style);
  return applyButtonStyle(style);
}
