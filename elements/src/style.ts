// SPDX-License-Identifier: Apache-2.0
// A constructed sheet works under a strict content policy, where a <style> tag would be refused.
const css = `
:host{--_bg:var(--lynerrum-surface,#fff);--_sunken:var(--lynerrum-sunken,#e9edf1);--_ink:var(--lynerrum-ink,#16202b);--_soft:var(--lynerrum-ink-soft,#4c5966);--_line:var(--lynerrum-line,#76828f);--_accent:var(--lynerrum-accent,#0b4a7a);--_on:var(--lynerrum-on-accent,#fff);--_bad:var(--lynerrum-danger,#9b2d1f);--_radius:var(--lynerrum-radius,10px);
display:block;font-family:var(--lynerrum-font,inherit);color:var(--_ink);line-height:1.45;font-variant-numeric:tabular-nums}
:host([mode=dark]){--_bg:var(--lynerrum-surface,#18222c);--_sunken:var(--lynerrum-sunken,#121b23);--_ink:var(--lynerrum-ink,#e8edf2);--_soft:var(--lynerrum-ink-soft,#a9b5c1);--_line:var(--lynerrum-line,#8593a1);--_accent:var(--lynerrum-accent,#8fc1ea);--_on:var(--lynerrum-on-accent,#0b1a27);--_bad:var(--lynerrum-danger,#f0a093)}
:host(lynerrum-price){display:inline}:host(lynerrum-price) p{display:inline}:host(lynerrum-price) .price{font-size:inherit}:host(lynerrum-price) .soft{margin-inline-start:.35em}
:host([hidden]){display:none}
*{box-sizing:border-box;margin:0;font:inherit;color:inherit}
.box{background:var(--_bg);border:1px solid var(--_line);border-radius:var(--_radius);overflow:hidden;container-type:inline-size}
.pic{display:block;width:100%;height:auto;aspect-ratio:1;object-fit:cover;background:var(--_sunken)}
.in{padding:1rem;display:grid;gap:.75rem;align-content:start}
@container (min-width:30rem){.product{display:grid;grid-template-columns:minmax(0,2fr) minmax(0,3fr)}.product .pic{height:100%}}
h2{font-size:1.2em;font-weight:650;line-height:1.2;overflow-wrap:anywhere}
.price{font-size:1.5em;font-weight:650;line-height:1.1}
.soft{color:var(--_soft);font-size:.9em}.bad{color:var(--_bad)}
label{display:grid;gap:.25rem;font-size:.9em}
select,input{min-height:44px;border:1px solid var(--_line);border-radius:var(--_radius);background:var(--_bg);padding:0 .6rem;font-size:1rem;width:100%}
input{text-align:right}
button,.go{display:inline-flex;align-items:center;justify-content:center;min-height:44px;padding:0 1.1rem;border-radius:var(--_radius);border:1px solid var(--_accent);background:var(--_accent);color:var(--_on);font-weight:650;text-decoration:none;cursor:pointer}
button:disabled{opacity:.6;cursor:default}
button.quiet{background:none;color:var(--_accent);border-color:transparent;padding:0 .5rem}
:focus-visible{outline:3px solid var(--_accent);outline-offset:2px}
.buy{display:grid;grid-template-columns:5.5rem 1fr;gap:.5rem;align-items:end}
ul{list-style:none;padding:0}
li{display:grid;grid-template-columns:3.25rem minmax(0,1fr) auto;gap:.5rem .75rem;align-items:center;padding:.75rem 0;border-top:1px solid var(--_line)}
li:first-child{border-top:0;padding-top:0}li .pic{border-radius:calc(var(--_radius)/2)}
.row{display:flex;justify-content:space-between;align-items:center;gap:1rem;flex-wrap:wrap}
.total{font-size:1.2em;font-weight:650}
.wait{min-height:8rem;background:var(--_sunken)}
.sr{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%);white-space:nowrap}
@media (forced-colors:active){button,.go{border:1px solid}}
`;
let made: CSSStyleSheet | null = null;
export function sheet(): CSSStyleSheet { if (!made) { made = new CSSStyleSheet(); made.replaceSync(css); } return made; }
