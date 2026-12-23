// SPDX-License-Identifier: AGPL-3.0-only
import { ButtonLink, Empty, useTitle } from "../ui/kit";
import s from "./store.module.css";

export function Lost() {
  useTitle("Page not found");
  return <main className={s.wrap}><Empty title="There is no page here" action={<ButtonLink look="primary" to="/">Go to the shop</ButtonLink>}>The address may be mistyped, or the product is no longer sold. Search above to find something like it.</Empty></main>;
}
