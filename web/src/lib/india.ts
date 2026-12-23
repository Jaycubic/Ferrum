// SPDX-License-Identifier: AGPL-3.0-only
// GST state codes, used for the place of supply.
export const STATES: readonly [string, string][] = [
  ["35", "Andaman and Nicobar Islands"], ["37", "Andhra Pradesh"], ["12", "Arunachal Pradesh"], ["18", "Assam"], ["10", "Bihar"],
  ["04", "Chandigarh"], ["22", "Chhattisgarh"], ["26", "Dadra and Nagar Haveli and Daman and Diu"], ["07", "Delhi"], ["30", "Goa"],
  ["24", "Gujarat"], ["06", "Haryana"], ["02", "Himachal Pradesh"], ["01", "Jammu and Kashmir"], ["20", "Jharkhand"], ["29", "Karnataka"],
  ["32", "Kerala"], ["38", "Ladakh"], ["31", "Lakshadweep"], ["23", "Madhya Pradesh"], ["27", "Maharashtra"], ["14", "Manipur"],
  ["17", "Meghalaya"], ["15", "Mizoram"], ["13", "Nagaland"], ["21", "Odisha"], ["34", "Puducherry"], ["03", "Punjab"], ["08", "Rajasthan"],
  ["11", "Sikkim"], ["33", "Tamil Nadu"], ["36", "Telangana"], ["16", "Tripura"], ["09", "Uttar Pradesh"], ["05", "Uttarakhand"], ["19", "West Bengal"],
];
export const stateName = (code: string): string => STATES.find(([c]) => c === code)?.[1] ?? code;
export const isPincode = (text: string): boolean => /^[1-9]\d{5}$/.test(text);
/** The first three digits of each state's pincodes: the same list as crates/lynerrum-kernel/src/place.rs. Change both together. */
const PINCODES: Record<string, [number, number][]> = {
  "01": [[180, 194]], "02": [[171, 177]], "03": [[140, 160]], "04": [[160, 160]], "05": [[244, 263]], "06": [[121, 136]],
  "07": [[110, 110]], "08": [[301, 345]], "09": [[201, 285]], "10": [[800, 855]], "11": [[737, 737]], "12": [[790, 792]],
  "13": [[797, 798]], "14": [[795, 795]], "15": [[796, 796]], "16": [[799, 799]], "17": [[793, 794]], "18": [[781, 788]],
  "19": [[700, 743]], "20": [[813, 835]], "21": [[751, 770]], "22": [[490, 497]], "23": [[450, 488]], "24": [[360, 396]],
  "26": [[362, 362], [396, 396]], "27": [[400, 445]], "29": [[560, 591]], "30": [[403, 403]], "31": [[682, 682]], "32": [[670, 695]],
  "33": [[600, 643]], "34": [[533, 533], [605, 605], [607, 607], [609, 609], [673, 673]], "35": [[744, 744]], "36": [[500, 509]], "37": [[500, 535]], "38": [[194, 194]],
};
/** False only when the pincode is certainly in another state. The state decides the tax on the invoice, so the server refuses such an address. */
export function stateFits(state: string, pincode: string): boolean {
  const start = Number(pincode.slice(0, 3)), has = (ranges: [number, number][] = []) => ranges.some(([a, b]) => a <= start && start <= b);
  return has(PINCODES[state]) || !Object.values(PINCODES).some(has);
}
/** What to say at both fields, or false when the two belong together or one is still missing. */
export const misplaced = (state: string, pincode: string): string | false =>
  state !== "" && isPincode(pincode) && !stateFits(state, pincode) && `${pincode} is not in ${stateName(state)}. Correct the pincode or the state.`;
export const isPhone = (text: string): boolean => /^(?:\+?91)?[6-9]\d{9}$/.test(text.replace(/[\s-]/g, ""));
export const isEmail = (text: string): boolean => /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(text);

const DIGITS = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/** Format and check character, so a typing mistake is caught before the invoice. */
export function isGstin(text: string): boolean {
  if (!/^\d{2}[A-Z]{5}\d{4}[A-Z][1-9A-Z]Z[0-9A-Z]$/.test(text) || !STATES.some(([c]) => c === text.slice(0, 2))) return false;
  let total = 0;
  for (let i = 0; i < 14; i++) {
    const n = DIGITS.indexOf(text.charAt(i)) * (i % 2 ? 2 : 1);
    total += Math.floor(n / 36) + (n % 36);
  }
  return DIGITS.charAt((36 - (total % 36)) % 36) === text.charAt(14);
}
