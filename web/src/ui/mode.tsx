// SPDX-License-Identifier: AGPL-3.0-only
import { useState } from "react";
import { chooseMode, chosenMode, type Mode } from "../lib/theme";
import { IconButton } from "./kit";
import type { IconName } from "./icons";

const NEXT: Record<Mode, [Mode, IconName, string]> = { auto: ["light", "screen", "Colours follow your device. Switch to light"], light: ["dark", "sun", "Light colours. Switch to dark"], dark: ["auto", "moon", "Dark colours. Follow your device"] };
export function ModeButton() {
  const [mode, setMode] = useState<Mode>(chosenMode() ?? "auto");
  const [next, icon, label] = NEXT[mode];
  return <IconButton icon={icon} label={label} onClick={() => { chooseMode(next); setMode(next); }} />;
}
