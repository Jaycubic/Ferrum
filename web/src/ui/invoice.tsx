// SPDX-License-Identifier: AGPL-3.0-only
// A tax invoice as Indian buyers expect it. It prints on one A4 page.
import type { Invoice } from "@lynerrum/client";
import { date } from "../lib/dates";
import { stateName } from "../lib/india";
import { format, percent } from "../lib/money";
import { AddressText } from "./address";
import { Icon } from "./icons";
import { Button, Empty } from "./kit";
import s from "./invoice.module.css";

const Print = () => <p data-noprint className={s.tools}><Button look="primary" onClick={() => window.print()}><Icon name="print" />Print or save as PDF</Button></p>;
export const InvoiceSheet = ({ of }: { of: Invoice }) => <><Print /><Sheet of={of} /></>;
/** Credit notes: an order that was refunded in parts has several. */
export function InvoiceSheets({ of }: { of: readonly Invoice[] }) {
  return of.length ? <><Print />{of.map((v) => <Sheet key={v.number} of={v} />)}</> : <Empty title="There are no credit notes">One is made for each refund of an invoiced order.</Empty>;
}
function Sheet({ of: v }: { of: Invoice }) {
  const local = v.igst.amount === 0, cash = (m: Invoice["total"]) => format(m, { exact: true });
  return (
    <article className={s.sheet}>
      <header><div><h1>{v.kind === "credit_note" ? "Credit note" : "Tax invoice"}</h1><p>{v.number}</p></div><dl><dt>Date</dt><dd>{date(v.date)}</dd>{v.refers_to && <><dt>For invoice</dt><dd>{v.refers_to}</dd></>}<dt>Order</dt><dd>{v.order_number}</dd><dt>Place of supply</dt><dd>{stateName(v.place_of_supply)} ({v.place_of_supply})</dd></dl></header>
      <div className={s.parties}>
        <section><h2>Sold by</h2><p><b>{v.seller.business_name}</b><br />{v.seller.address}{v.seller.gstin && <><br />GSTIN {v.seller.gstin}</>}</p></section>
        <section><h2>Bill to</h2>{v.buyer.name !== v.buyer.address.name && <b>{v.buyer.name}</b>}<AddressText of={v.buyer.address} />{v.buyer.gstin && <p>GSTIN {v.buyer.gstin}</p>}</section>
      </div>
      <div className={s.scroll} role="region" aria-label="Invoice lines" tabIndex={0}><table>
        <thead><tr><th scope="col">Description</th><th scope="col">HSN</th><th scope="col">Qty</th><th scope="col">Taxable</th><th scope="col">Rate</th>{local ? <><th scope="col">CGST</th><th scope="col">SGST</th></> : <th scope="col">IGST</th>}<th scope="col">Total</th></tr></thead>
        <tbody>{v.lines.map((l, i) => <tr key={i}><td>{l.description}</td><td>{l.hsn ?? "None"}</td><td>{l.quantity}</td><td>{cash(l.taxable)}</td><td>{percent(l.rate_bp)}</td>{local ? <><td>{cash(l.cgst)}</td><td>{cash(l.sgst)}</td></> : <td>{cash(l.igst)}</td>}<td>{cash(l.total)}</td></tr>)}</tbody>
        <tfoot><tr><th scope="row" colSpan={3}>Total</th><td>{cash(v.taxable)}</td><td />{local ? <><td>{cash(v.cgst)}</td><td>{cash(v.sgst)}</td></> : <td>{cash(v.igst)}</td>}<td><b>{cash(v.total)}</b></td></tr></tfoot>
      </table></div>
      <footer>Made by computer. It needs no signature. Questions: {v.seller.support_email}</footer>
    </article>
  );
}
