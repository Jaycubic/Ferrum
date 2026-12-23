// SPDX-License-Identifier: AGPL-3.0-only
/** The server names the field as `home[1].title`; people know it as a place on this page. */
export const claimAt = (detail: string): string => detail.replace(/`home\[(\d+)\][^`]*`/, (_m, n: string) => `Section ${Number(n) + 1} of the front page`).replace("`tagline`", "The line about the shop");
