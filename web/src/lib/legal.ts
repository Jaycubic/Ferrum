// SPDX-License-Identifier: AGPL-3.0-only
// The server saves no shop setting until these are filled in, and a new shop has none of them.
import type { ShopInfo } from "@lynerrum/client";
import { isEmail, isGstin } from "./india";

export type Legal = ShopInfo["legal"];
/** Landlines count too, so this is wider than a buyer's mobile number. */
const callable = (text: string) => /^\+?[\d -]+$/.test(text) && text.length <= 24 && /^\d{6,15}$/.test(text.replace(/\D/g, ""));

/** What is wrong with each detail, in the order of the form. */
export function legalProblems(l: Legal): Partial<Record<keyof Legal, string>> {
  const out: Partial<Record<keyof Legal, string>> = {};
  if (!l.business_name.trim()) out.business_name = "Type the registered name of the business.";
  if (!l.address.trim()) out.address = "Type the address of the business.";
  if (l.gstin && !isGstin(l.gstin)) out.gstin = "This GSTIN does not pass its check.";
  if (!isEmail(l.support_email.trim())) out.support_email = "Type an email address.";
  if (!callable(l.support_phone.trim())) out.support_phone = "Type a phone number, such as 020 5550 0142.";
  if (!l.grievance_officer.trim()) out.grievance_officer = "Type a name and how to reach them.";
  return out;
}
export const legalMissing = (l: Legal): boolean => Object.keys(legalProblems(l)).length > 0;
/** The checks of the compliance page that these details answer. */
export const LEGAL_CHECKS = ["business", "support", "grievance", "gstin"];
