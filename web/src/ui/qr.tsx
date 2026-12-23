// SPDX-License-Identifier: AGPL-3.0-only
// Drawn here, so the secret never travels to another service.
import qrcode from "qrcode-generator";
import { useMemo } from "react";
import s from "./ui.module.css";

export function Qr({ text }: { text: string }) {
  const { path, size } = useMemo(() => { const q = qrcode(0, "M"); q.addData(text); q.make(); const n = q.getModuleCount(); let path = ""; for (let y = 0; y < n; y++) for (let x = 0; x < n; x++) if (q.isDark(y, x)) path += `M${x} ${y}h1v1h-1z`; return { path, size: n }; }, [text]);
  return <div className={s.qr}><svg role="img" aria-label="QR code for your authenticator app" viewBox={`0 0 ${size} ${size}`} width={196} height={196} shapeRendering="crispEdges"><path d={path} fill="#16202b" /></svg></div>;
}
