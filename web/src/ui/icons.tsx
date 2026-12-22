// SPDX-License-Identifier: AGPL-3.0-only
// One set, drawn for Lynerrum: 20 unit grid, 1.75 stroke, square ends and mitred corners, like cut bar stock.
const PATHS = {
  search: "M12.8 12.8 17.5 17.5M8.5 14a5.5 5.5 0 1 0 0-11 5.5 5.5 0 0 0 0 11Z",
  cart: "M1.5 3H4l2 10h9.5L17.5 6H4.8M7 17h1M14 17h1",
  person: "M10 9.5a3.25 3.25 0 1 0 0-6.5 3.25 3.25 0 0 0 0 6.5ZM3.5 17.5v-1.7c0-2 1.6-3.3 3.6-3.3h5.8c2 0 3.6 1.3 3.6 3.3v1.7",
  menu: "M2.5 5h15M2.5 10h15M2.5 15h15",
  close: "M4.5 4.5l11 11M15.5 4.5l-11 11",
  plus: "M10 4v12M4 10h12",
  minus: "M4 10h12",
  right: "M7.5 4.5 13 10l-5.5 5.5",
  left: "M12.5 4.5 7 10l5.5 5.5",
  down: "M4.5 7.5 10 13l5.5-5.5",
  up: "M4.5 12.5 10 7l5.5 5.5",
  check: "M3.5 10.5 8 15l8.5-10",
  alert: "M10 3 18 17H2L10 3ZM10 8v4M10 14.2v.6",
  info: "M10 17.5a7.5 7.5 0 1 0 0-15 7.5 7.5 0 0 0 0 15ZM10 9v5M10 6v.6",
  trash: "M3 5.5h14M7.5 5.5v-3h5v3M5 5.5l.8 12h8.4l.8-12",
  edit: "M3 17l.8-4L13.5 3.3l3.2 3.2L7 16.2 3 17Z",
  copy: "M7 7h10v10H7zM13 7V3H3v10h4",
  truck: "M1.5 4.5h10v9h-10zM11.5 8h4l3 3v2.5h-7M5 16.2v.1M15 16.2v.1",
  box: "M3 6.5 10 3l7 3.5v7.8L10 17.5l-7-3.2V6.5ZM3 6.5 10 10l7-3.5M10 10v7.5",
  upload: "M10 13V3.5M6 7l4-4 4 4M3 13v4h14v-4",
  download: "M10 3v9.5M6 9l4 4 4-4M3 13v4h14v-4",
  sun: "M10 13.2a3.2 3.2 0 1 0 0-6.4 3.2 3.2 0 0 0 0 6.4ZM10 1.8v1.7M10 16.5v1.7M1.8 10h1.7M16.5 10h1.7M4.2 4.2l1.2 1.2M14.6 14.6l1.2 1.2M4.2 15.8l1.2-1.2M14.6 5.4l1.2-1.2",
  moon: "M16.5 12A7 7 0 0 1 8 3.5a7 7 0 1 0 8.5 8.5Z",
  screen: "M2.5 3.5h15v10h-15zM7 17h6M10 13.5V17",
  filter: "M2.5 5h15M5.5 10h9M8 15h4",
  print: "M5.5 7V2.5h9V7M5.5 14h-3V7h15v7h-3M5.5 11.5h9v6h-9z",
  lock: "M4 9h12v8.5H4zM6.5 9V6.2a3.5 3.5 0 0 1 7 0V9",
  returns: "M7 3.5 3 7.5l4 4M3 7.5h9a4.5 4.5 0 0 1 0 9H7",
  today: "M3 4.5h14v13H3zM3 8.5h14M7 2.5v4M13 2.5v4M7 13l2 2 4-4",
  orders: "M4 2.5h12v15l-3-1.8-3 1.8-3-1.8-3 1.8v-15ZM7 7h6M7 10.5h6",
  tag: "M3 3h7l7.5 7.5-7 7L3 10V3ZM6.8 6.8v.1",
  shelf: "M2.5 7h15M2.5 16.5h15M5 3h4v4H5zM11 11h4.5v5.5H11zM5 12.5h3.5v4H5z",
  people: "M7.5 9a2.8 2.8 0 1 0 0-5.6 2.8 2.8 0 0 0 0 5.6ZM1.8 16.5v-1c0-1.7 1.3-3 3-3h5.4c1.7 0 3 1.3 3 3v1M13 3.6a2.8 2.8 0 0 1 0 5.2M15.2 12.5c1.7 0 3 1.3 3 3v1",
  star: "M10 2.8l2.2 4.8 5.2.6-3.9 3.5 1.1 5.1L10 14.2l-4.6 2.6 1.1-5.1L2.6 8.2l5.2-.6L10 2.8Z",
  trade: "M2.5 17.5V8L10 3l7.5 5v9.5M6.5 17.5v-7h7v7M6.5 14h7",
  chart: "M3 2.5v15h14.5M7 14v-4M11 14V6M15 14V9",
  shield: "M10 2.5l6.5 2.3v5c0 3.6-2.6 6.4-6.5 7.7-3.9-1.3-6.5-4.1-6.5-7.7v-5L10 2.5ZM7 10l2.2 2.2L13.2 8",
  gear: "M10 13a3 3 0 1 0 0-6 3 3 0 0 0 0 6ZM10 2v3M10 15v3M2 10h3M15 10h3M4.3 4.3l2.2 2.2M13.5 13.5l2.2 2.2M4.3 15.7l2.2-2.2M13.5 6.5l2.2-2.2",
  key: "M7 13.5a4 4 0 1 0 0-8 4 4 0 0 0 0 8ZM11 9.5h7M15.5 9.5v3.5",
  link: "M8 12l4-4M9 5.5l2-2a3.9 3.9 0 0 1 5.5 5.5l-2 2M11 14.5l-2 2A3.9 3.9 0 0 1 3.5 11l2-2",
  out: "M8 3H3v14h5M8 10h9.5M13.5 6l4 4-4 4",
  external: "M8 4H3.5v12.5H16V12M11.5 3H17v5.5M17 3l-7.5 7.5",
  plug: "M7 2.5v4M13 2.5v4M4.5 6.5h11V10a4.5 4.5 0 0 1-4.5 4.5H9A4.5 4.5 0 0 1 4.5 10V6.5ZM10 14.5v3.5",
  bell: "M4 14.5h12l-1.5-2.5V8a4.5 4.5 0 0 0-9 0v4L4 14.5ZM8.5 17.2h3",
  journal: "M4 2.5h12v15H4zM7 2.5v15M9.8 7H13M9.8 10.5H13",
  card: "M2.5 4h15v12h-15zM2.5 8h15M5.5 12.5H9",
  server: "M3 3h14v5.5H3zM3 11.5h14V17H3zM6 5.8v.1M6 14.2v.1",
} as const;
export type IconName = keyof typeof PATHS;
export function Icon({ name, size = 20, label, className }: { name: IconName; size?: number; label?: string; className?: string | undefined }) {
  return (
    <svg className={className} width={size} height={size} viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="square" strokeLinejoin="miter" focusable="false"
      {...(label ? { role: "img", "aria-label": label } : { "aria-hidden": true })}><path d={PATHS[name]} /></svg>
  );
}
