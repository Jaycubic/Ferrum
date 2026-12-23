// SPDX-License-Identifier: AGPL-3.0-only
import { mount } from "../app";
import { enterFromHost } from "../lib/host-session";
import { baseOf } from "../lib/panel";
import { Trade } from "./trade";

document.documentElement.dataset["density"] = "compact";
mount(<Trade />, baseOf(window.location.pathname, "/trade-desk", "/panel/trade"), enterFromHost);
