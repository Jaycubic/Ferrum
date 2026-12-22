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
