// SPDX-License-Identifier: AGPL-3.0-only
export const cx = (...names: (string | false | null | undefined)[]): string => names.filter(Boolean).join(" ");
