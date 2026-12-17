import { READER_KEY, readerIn } from "./reader";

/**
 * A page's first script, before any module loads: marks a stored reader on the
 * root, by the rule the app reads the hint with, so the bar paints theirs.
 */
export const readerMark = `try{if((${readerIn})(localStorage.getItem(${JSON.stringify(READER_KEY)}))){document.documentElement.setAttribute("data-reader","")}}catch(_){}`;
