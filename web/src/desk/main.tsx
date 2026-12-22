// SPDX-License-Identifier: AGPL-3.0-only
import { mount } from "../app";
import { baseOf } from "../lib/panel";
import { Desk } from "./desk";

document.documentElement.dataset["density"] = "compact";
// A host page cannot sign staff in: they use their own session, on a shared domain.
mount(<Desk />, baseOf(window.location.pathname, "/desk", "/panel/desk"));
