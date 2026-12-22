// SPDX-License-Identifier: AGPL-3.0-only
import type { Address } from "@lynerrum/client";
import { isPhone, isPincode, misplaced, stateName, STATES } from "../lib/india";
import { SelectField, TextField, ui, type Form } from "./kit";

export type AddressForm = Record<keyof Address, string>;
export const blankAddress: AddressForm = { name: "", phone: "", line1: "", line2: "", city: "", state_code: "", pincode: "" };
export const toForm = (a: Address): AddressForm => ({ ...a, line2: a.line2 ?? "" });
export const toAddress = (f: AddressForm): Address => ({
  name: f.name.trim(), phone: f.phone.replace(/[\s-]/g, ""), line1: f.line1.trim(), line2: f.line2.trim() || null, city: f.city.trim(), state_code: f.state_code, pincode: f.pincode.trim(),
});
export const checkAddress = (f: AddressForm) => ({
  name: !f.name.trim() && "Type the name of the person who receives it.",
  phone: !isPhone(f.phone) && "Type a 10-digit mobile number. The courier calls it.",
  line1: !f.line1.trim() && "Type the house and street.",
  city: !f.city.trim() && "Type the city or town.",
  state_code: !f.state_code ? "Choose a state." : misplaced(f.state_code, f.pincode.trim()),
  pincode: !isPincode(f.pincode.trim()) ? "A pincode has 6 digits." : misplaced(f.state_code, f.pincode.trim()),
});
export function AddressFields<T extends AddressForm>({ form, section = "shipping" }: { form: Form<T>; section?: "shipping" | "billing" }) {
  const on = (name: keyof AddressForm) => form.bind(name as keyof T & string), auto = (token: string) => `${section} ${token}`;
  return (
    <div className={ui.stack}>
      <div className={ui.two}><TextField label="Full name" autoComplete={auto("name")} {...on("name")} /><TextField label="Mobile number" type="tel" inputMode="tel" autoComplete={auto("tel")} {...on("phone")} /></div>
      <TextField label="House and street" autoComplete={auto("address-line1")} {...on("line1")} />
      <TextField label="Area or landmark" optional autoComplete={auto("address-line2")} {...on("line2")} />
      <div className={ui.two}><TextField label="Pincode" inputMode="numeric" maxLength={6} autoComplete={auto("postal-code")} {...on("pincode")} /><TextField label="City or town" autoComplete={auto("address-level2")} {...on("city")} /></div>
      <SelectField label="State" autoComplete={auto("address-level1")} {...on("state_code")}><option value="">Choose a state</option>{STATES.map(([code, name]) => <option key={code} value={code}>{name}</option>)}</SelectField>
    </div>
  );
}
export function AddressText({ of }: { of: Address }) {
  return <address style={{ fontStyle: "normal" }}>{of.name}<br />{of.line1}{of.line2 && <><br />{of.line2}</>}<br />{of.city} {of.pincode}<br />{stateName(of.state_code)}<br /><span className="num">{of.phone}</span></address>;
}
