// SPDX-License-Identifier: AGPL-3.0-only
import { mount } from "../app";
import { Console } from "./console";

document.documentElement.dataset["density"] = "compact";
mount(<Console />, "/operator");
