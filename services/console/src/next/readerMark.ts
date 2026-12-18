import { readReader } from "./reader";

/**
 * A page's first script, before any module loads: marks a stored reader on the
 * root, by the rule the app reads the hint with, so the bar paints theirs.
 */
// Reading `localStorage` itself throws where storage is blocked.
export const readerMark = `try{if((${readReader})(localStorage)){document.documentElement.setAttribute("data-reader","")}}catch(_){}`;
