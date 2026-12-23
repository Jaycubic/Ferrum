// SPDX-License-Identifier: AGPL-3.0-only
// lynerrum-mock: an invented shop. No person, business or order here is real.
import { createHash } from "node:crypto";
import type {
  Address, Category, Customer, Extension, FullReview, Location, Media, Member, Money, Order, OrderState, Organisation, OrganisationPayment, PriceList, PriceTier, Product, Promotion, ShopInfo, Staff, SupplyOrder, Theme, Webhook,
} from "../../clients/ts/src/contract.ts";
import type { Plan, Tenant } from "../../clients/ts/src/operator.ts";
import type { MaterialName } from "./art.ts";

export const uid = (name: string): string => {
  const h = createHash("sha256").update(name).digest("hex");
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-4${h.slice(13, 16)}-a${h.slice(17, 20)}-${h.slice(20, 32)}`;
};
export const inr = (rupees: number): Money => ({ amount: Math.round(rupees * 100), currency: "INR" });
export const paise = (amount: number): Money => ({ amount, currency: "INR" });
/** Adds the check character, so invented numbers pass the same test as real ones. */
const gst = (first14: string): string => {
  const set = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
  const total = [...first14].reduce((n, c, i) => { const v = set.indexOf(c) * (i % 2 ? 2 : 1); return n + Math.floor(v / 36) + (v % 36); }, 0);
  return first14 + set.charAt((36 - (total % 36)) % 36);
};
const DAY = 86_400_000;
export const ago = (days: number, minutes = 0): string => new Date(Date.now() - days * DAY - minutes * 60_000).toISOString();
export const ahead = (days: number): string => new Date(Date.now() + days * DAY).toISOString();
export const dayOf = (time: string): string => time.slice(0, 10);

const cat = (slug: string, name: string, position: number, parent: string | null = null): Category => ({ id: uid(`cat-${slug}`), parent_id: parent ? uid(`cat-${parent}`) : null, name, slug, position });
export const categories: Category[] = [
  cat("cookware", "Cookware", 0), cat("tawas", "Tawas", 0, "cookware"), cat("kadais", "Kadais", 1, "cookware"), cat("pots", "Pots and pans", 2, "cookware"),
  cat("tableware", "Tableware", 1), cat("thalis", "Thalis and bowls", 0, "tableware"), cat("cups", "Cups and jugs", 1, "tableware"),
  cat("storage", "Storage", 2), cat("tools", "Kitchen tools", 3), cat("lamps", "Lamps", 4),
  cat("linen", "Linen", 5), cat("care", "Care and seasoning", 6),
];
export const media = new Map<string, { shape: string; a: MaterialName; b: MaterialName; ground: string; view: number }>();
function picture(slug: string, alt: string, shape: string, a: MaterialName, b: MaterialName, ground: string, view: number): Media {
  const file = `${slug}-${view}.svg`;
  media.set(file, { shape, a, b, ground, view });
  return { id: uid(`media-${file}`), url: `/media/${file}`, alt: view === 1 ? `${alt}, seen close` : view === 2 ? `${alt}, on dark cloth` : alt, width: 800, height: 800 };
}

type V = [suffix: string, options: Record<string, string>, rupees: number, stock: number, grams: number, was?: number];
interface P { slug: string; title: string; cats: string[]; alt: string; art: [string, MaterialName, MaterialName, string]; text: string; points: string[]; attrs: [string, string][]; sku: string; v: V[]; pack?: number; brand?: string; hsn?: string; tax?: string; rating?: [number, number]; maker?: string }
const IRON: [string, string][] = [["Material", "Cast iron"], ["Coating", "None"], ["Works on", "Gas, induction, wood fire"]];
const BRASS: [string, string][] = [["Material", "Brass"], ["Finish", "Hand polished"]];
const LIST: P[] = [
  { slug: "cast-iron-dosa-tawa", title: "Cast iron dosa tawa, pre-seasoned", cats: ["cookware", "tawas"], alt: "Round flat cast iron tawa with a long handle", art: ["tawa", "iron", "iron", "cool"], sku: "TAWA", hsn: "7323", rating: [46, 312],
    text: "A flat, heavy tawa that holds its heat, so the tenth dosa cooks like the first.", points: ["Seasoned with groundnut oil, ready for the first meal", "4 mm base, will not warp", "Weighs 2.4 kg in the 28 cm size: lift it with two hands"], attrs: [...IRON, ["Handle", "Cast in one piece"]],
    v: [["28", { Size: "28 cm" }, 1499, 84, 2400, 1499], ["30", { Size: "30 cm" }, 1749, 31, 2850, 1749], ["33", { Size: "33 cm" }, 2099, 0, 3400]] },
  { slug: "roti-tawa-pack-of-2", title: "Roti tawa, pack of 2", cats: ["cookware", "tawas"], alt: "Shallow iron roti tawa", art: ["tawa", "slate", "iron", "warm"], sku: "ROTI2", hsn: "7323", rating: [43, 88],
    text: "Two light iron tawas for everyday rotis and phulkas.", points: ["900 g each", "Slight curve in the middle, so ghee stays put"], attrs: [["Material", "Rolled iron"], ["Works on", "Gas, wood fire"], ["In the box", "2 tawas"]], v: [["25", { Size: "25 cm" }, 1798, 46, 1800]] },
  { slug: "deep-kadai", title: "Deep kadai, cast iron", cats: ["cookware", "kadais"], alt: "Deep cast iron kadai with two loop handles", art: ["kadai", "iron", "iron", "warm"], sku: "KADAI", hsn: "7323", rating: [47, 204],
    text: "Deep enough to fry a kilo of pakoras, heavy enough to keep the oil steady while you do.", points: ["Two loop handles, wide enough for a cloth", "Flat base sits firmly on a gas ring"], attrs: IRON,
    v: [["2L", { Size: "2 litre" }, 1490, 52, 2600], ["3L", { Size: "3 litre" }, 1890, 63, 3500], ["5L", { Size: "5 litre" }, 2790, 4, 4900]] },
  { slug: "copper-base-kadai", title: "Serving kadai with copper finish", cats: ["cookware", "kadais"], alt: "Copper coloured serving kadai", art: ["kadai", "copper", "brass", "rose"], sku: "SKADAI", hsn: "7418", rating: [41, 37],
    text: "Goes from the kitchen to the table. Tinned inside, so sour gravies are safe.", points: ["Tin lining, food safe", "Not for deep frying"], attrs: [["Material", "Copper"], ["Lining", "Tin"], ["Works on", "Gas"]], v: [["1L", { Size: "1 litre" }, 1650, 22, 900], ["2L", { Size: "2 litre" }, 2240, 15, 1400]] },
  { slug: "ridged-grill-pan", title: "Ridged grill pan, 26 cm", cats: ["cookware", "pots"], alt: "Square cast iron grill pan with ridges", art: ["grill", "iron", "iron", "green"], sku: "GRILL", hsn: "7323", rating: [44, 96],
    text: "High ridges for paneer, corn and sandwiches with clean dark lines.", points: ["Pours from both sides", "Oven safe"], attrs: IRON, v: [["26", { Size: "26 cm" }, 1640, 38, 2900]] },
  { slug: "dutch-oven", title: "Dutch oven, 5 litre", cats: ["cookware", "pots"], alt: "Lidded cast iron pot with a brass knob", art: ["pot", "blue", "brass", "cool"], sku: "DUTCH", hsn: "7323", rating: [48, 141],
    text: "Slow dal, biryani or bread. The heavy lid returns the steam to the pot.", points: ["Glazed inside, so there is nothing to season", "Brass knob stays cool longer"], attrs: [["Material", "Enamelled cast iron"], ["Coating", "Glass enamel"], ["Works on", "Gas, induction, oven"]],
    v: [["5L-BL", { Colour: "Prussian blue" }, 4250, 18, 5200], ["5L-RD", { Colour: "Oxide red" }, 4250, 7, 5200], ["5L-GR", { Colour: "Leaf green" }, 4250, 0, 5200]] },
  { slug: "tadka-pan", title: "Tadka pan with wooden handle", cats: ["cookware", "pots"], alt: "Small iron tempering pan with a wooden handle", art: ["tadka", "iron", "wood", "ochre"], sku: "TADKA", hsn: "7323", rating: [45, 171],
    text: "Small, deep and quick to heat: the right size for a spoon of ghee and a pinch of hing.", points: ["Holds 200 ml", "Sheesham handle"], attrs: [["Material", "Cast iron"], ["Handle", "Sheesham wood"]], v: [["12", { Size: "12 cm" }, 549, 120, 620]] },
  { slug: "stock-pot-steel", title: "Stock pot, tri-ply steel", cats: ["cookware", "pots"], alt: "Stainless steel stock pot with lid", art: ["pot", "steel", "iron", "warm"], sku: "STOCK", hsn: "7323", rating: [42, 54],
    text: "Three layers of metal carry heat up the sides, so sambar does not catch at the bottom.", points: ["Marks inside every litre", "Dishwasher safe"], attrs: [["Material", "Stainless steel"], ["Works on", "Gas, induction"]], v: [["6L", { Size: "6 litre" }, 2890, 25, 2300], ["9L", { Size: "9 litre" }, 3690, 12, 3100]] },
  { slug: "kansa-thali-set", title: "Kansa thali set for one", cats: ["tableware", "thalis"], alt: "Bronze thali with three small bowls", art: ["thali", "brass", "brass", "rose"], sku: "THALI", hsn: "7418", rating: [49, 63],
    text: "A 30 cm thali and three katoris, beaten by hand and polished without lacquer.", points: ["Darkens with use, brightens with tamarind", "Each one shows its hammer marks"], attrs: [["Material", "Kansa (bronze)"], ["In the box", "1 thali, 3 katoris"]], v: [["SET", { Set: "4 pieces" }, 3450, 16, 1500], ["SET4", { Set: "For four, 16 pieces" }, 12900, 3, 6000]] },
  { slug: "steel-thali-set", title: "Steel thali set, matte", cats: ["tableware", "thalis"], alt: "Matte steel thali with three bowls", art: ["thali", "steel", "steel", "cool"], sku: "STHALI", hsn: "7323", rating: [44, 118], pack: 2,
    text: "Everyday steel with a soft matte face that hides scratches.", points: ["Stacks flat", "Sold in pairs"], attrs: [["Material", "Stainless steel 304"], ["In the box", "1 thali, 3 katoris"]], v: [["1", { Set: "4 pieces" }, 780, 240, 700]] },
  { slug: "stoneware-serving-bowl", title: "Stoneware serving bowl", cats: ["tableware", "thalis"], alt: "Wide glazed bowl with a zigzag line", art: ["bowl", "cream", "indigo", "blue"], sku: "BOWL", hsn: "6912", rating: [46, 72], maker: "Clay studio, Khurja",
    text: "Wide and low, for rice, salad or a mountain of fruit.", points: ["Glaze fired at 1,220 °C", "Microwave safe"], attrs: [["Material", "Stoneware"], ["Holds", "2.2 litre"]], v: [["CR", { Colour: "Cream" }, 1190, 34, 1300], ["TC", { Colour: "Terracotta" }, 1190, 9, 1300]] },
  { slug: "stoneware-mug", title: "Stoneware chai mug, set of 2", cats: ["tableware", "cups"], alt: "Straight glazed mug", art: ["mug", "leaf", "leaf", "green"], sku: "MUG", hsn: "6912", rating: [45, 209], maker: "Clay studio, Khurja",
    text: "Holds 280 ml and fits four fingers through the handle.", points: ["Set of 2", "Dishwasher safe"], attrs: [["Material", "Stoneware"], ["Holds", "280 ml"]], v: [["GR", { Colour: "Leaf green" }, 690, 88, 760], ["BL", { Colour: "Indigo" }, 690, 41, 760], ["TC", { Colour: "Terracotta" }, 690, 0, 760]] },
  { slug: "copper-water-bottle", title: "Copper water bottle, 1 litre", cats: ["tableware", "cups"], alt: "Ribbed copper bottle with a screw cap", art: ["bottle", "copper", "copper", "rose"], sku: "BOTTLE", hsn: "7418", rating: [43, 265],
    text: "One sheet of copper, no joints to leak. For water only.", points: ["Leak tested", "Clean with lemon and salt"], attrs: [["Material", "Copper"], ["Holds", "1 litre"]], v: [["1L", { Size: "1 litre" }, 1090, 77, 380]] },
  { slug: "brass-lota", title: "Brass lota", cats: ["tableware", "cups"], alt: "Round brass water pot", art: ["lota", "brass", "brass", "warm"], sku: "LOTA", hsn: "7418", rating: [47, 58],
    text: "The oldest shape in the house. Pours without a drip.", points: ["Cast, then turned on a lathe"], attrs: BRASS, v: [["S", { Size: "Small, 400 ml" }, 640, 60, 340], ["L", { Size: "Large, 900 ml" }, 1080, 28, 620]] },
  { slug: "masala-dabba", title: "Masala dabba with seven bowls", cats: ["storage"], alt: "Round steel spice box with seven filled bowls", art: ["dabba", "steel", "steel", "ochre"], sku: "DABBA", hsn: "7323", rating: [48, 397],
    text: "Seven spices, one lid, one hand. The bowls lift out for refilling.", points: ["Inner lid stops spices mixing", "Spoon included"], attrs: [["Material", "Stainless steel"], ["In the box", "Box, 7 bowls, spoon"]], v: [["STL", { Material: "Steel" }, 1290, 102, 1100], ["BRS", { Material: "Brass" }, 2850, 11, 1700]] },
  { slug: "glass-storage-jar", title: "Glass storage jar with mango wood lid", cats: ["storage"], alt: "Glass jar of beans with a wooden lid", art: ["jar", "glass", "ochre", "green"], sku: "JAR", hsn: "7013", rating: [42, 133], pack: 3,
    text: "See what is left before you shop. The lid seals with a silicone ring.", points: ["Sold in threes", "Lid is not dishwasher safe"], attrs: [["Material", "Borosilicate glass"], ["Lid", "Mango wood"]], v: [["750", { Size: "750 ml" }, 340, 180, 420], ["1500", { Size: "1.5 litre" }, 460, 96, 640]] },
  { slug: "cane-basket", title: "Cane market basket", cats: ["storage"], alt: "Woven cane basket with a tall handle", art: ["basket", "wood", "wood", "green"], sku: "BASKET", hsn: "4602", rating: [45, 41], maker: "Weavers' group, Barpeta",
    text: "Carries 8 kg of vegetables and stands by itself.", points: ["Woven by hand, so sizes vary by 1 cm"], attrs: [["Material", "Cane"], ["Carries", "8 kg"]], v: [["M", { Size: "Medium" }, 980, 19, 700]] },
  { slug: "acacia-board", title: "Acacia chopping board", cats: ["tools"], alt: "Thick wooden chopping board", art: ["board", "wood", "wood", "cool"], sku: "BOARD", hsn: "4419", rating: [44, 87],
    text: "End to end one piece of wood, 3 cm thick, kind to knives.", points: ["Oil it once a month"], attrs: [["Material", "Acacia wood"], ["Thickness", "3 cm"]], v: [["35", { Size: "35 cm" }, 1150, 44, 1500], ["45", { Size: "45 cm" }, 1590, 20, 2300]] },
  { slug: "granite-mortar", title: "Granite mortar and pestle", cats: ["tools"], alt: "Stone mortar with its pestle", art: ["mortar", "slate", "slate", "warm"], sku: "MORTAR", hsn: "6815", rating: [46, 166],
    text: "Rough inside, smooth outside. Heavy enough to stay where you put it.", points: ["Rinse with rice flour before first use"], attrs: [["Material", "Granite"], ["Weight", "3.8 kg"]], v: [["15", { Size: "15 cm" }, 1240, 27, 3800]] },
  { slug: "neem-spoon-set", title: "Neem wood spoons, set of 4", cats: ["tools"], alt: "Four wooden spoons in a jar", art: ["spoons", "clay", "wood", "blue"], sku: "SPOON", hsn: "4419", rating: [43, 122],
    text: "Quiet on iron, safe on enamel.", points: ["Set of 4", "No varnish"], attrs: [["Material", "Neem wood"], ["In the box", "4 spoons"]], v: [["4", { Set: "4 spoons" }, 590, 73, 300]] },
  { slug: "brass-diya", title: "Brass diya", cats: ["lamps"], alt: "Low brass oil lamp, lit", art: ["diya", "brass", "brass", "ochre"], sku: "DIYA", hsn: "7418", rating: [48, 256], pack: 2,
    text: "A low, wide lamp that burns for four hours on two spoons of oil.", points: ["Sold in pairs"], attrs: BRASS, v: [["S", { Size: "Small" }, 260, 320, 180], ["L", { Size: "Large" }, 480, 140, 360]] },
  { slug: "samai-lamp", title: "Samai standing lamp", cats: ["lamps"], alt: "Tall brass standing lamp with two flames", art: ["samai", "brass", "brass", "rose"], sku: "SAMAI", hsn: "7418", rating: [47, 39],
    text: "Three parts that screw together, five wicks, one steady foot.", points: ["Comes apart for polishing"], attrs: BRASS, v: [["30", { Height: "30 cm" }, 2490, 13, 1900], ["45", { Height: "45 cm" }, 4190, 5, 3400]] },
  { slug: "handloom-kitchen-towels", title: "Handloom kitchen towels, set of 3", cats: ["linen"], alt: "Three folded towels with woven stripes", art: ["linen", "indigo", "cream", "cool"], sku: "TOWEL", hsn: "6302", tax: "gst_5", rating: [46, 184], maker: "Handloom co-operative, Kannur",
    text: "Thirsty cotton that gets softer for the first ten washes and then stays that way.", points: ["45 by 70 cm", "Loop for hanging"], attrs: [["Material", "Cotton"], ["Weave", "Honeycomb"]], v: [["IN", { Colour: "Indigo" }, 540, 95, 330], ["RD", { Colour: "Madder red" }, 540, 38, 330], ["OC", { Colour: "Turmeric" }, 540, 6, 330]] },
  { slug: "block-print-cushion", title: "Block print cushion cover", cats: ["linen"], alt: "Square cushion with printed diamonds", art: ["cushion", "red", "cream", "warm"], sku: "CUSHION", hsn: "6304", tax: "gst_5", rating: [44, 77], maker: "Printers' workshop, Bagru",
    text: "Printed by hand with teak blocks and vegetable dye.", points: ["40 by 40 cm", "Cover only"], attrs: [["Material", "Cotton"], ["Print", "Hand block"]], v: [["RD", { Colour: "Madder red" }, 480, 64, 180], ["IN", { Colour: "Indigo" }, 480, 52, 180]] },
  { slug: "seasoning-oil", title: "Seasoning oil for iron", cats: ["care"], alt: "Brown bottle of seasoning oil", art: ["oil", "dark", "ochre", "ochre"], sku: "OIL", hsn: "1515", tax: "gst_5", rating: [45, 90],
    text: "Flaxseed oil with a narrow spout. Three thin coats bring back an old pan.", points: ["250 ml, about 40 uses"], attrs: [["Contents", "Flaxseed oil"], ["Best before", "18 months from packing"]], v: [["250", { Size: "250 ml" }, 390, 156, 280]] },
  { slug: "coir-scrub-brush", title: "Coir scrub brush", cats: ["care"], alt: "Wooden brush with coir bristles", art: ["brush", "wood", "ochre", "green"], sku: "BRUSH", hsn: "9603", rating: [41, 68], pack: 2,
    text: "Stiff enough for burnt masala, gentle enough for seasoning.", points: ["Sold in pairs", "Compost it when it is worn out"], attrs: [["Material", "Coir and rubberwood"]], v: [["1", { Size: "One size" }, 145, 210, 120]] },
  { slug: "terracotta-planter", title: "Terracotta window planter", cats: ["storage"], alt: "Clay planter with long leaves", art: ["planter", "clay", "leaf", "blue"], sku: "PLANT", hsn: "6914", rating: [43, 29], maker: "Clay studio, Khurja",
    text: "For the tulsi by the kitchen window. Drain hole and saucer included.", points: ["Plant not included"], attrs: [["Material", "Terracotta"], ["In the box", "Pot, saucer"]], v: [["18", { Size: "18 cm" }, 420, 57, 1600]] },
];
const SWATCH: Record<string, MaterialName> = { "Oxide red": "red", "Leaf green": "leaf", Terracotta: "clay", Indigo: "indigo", "Madder red": "red", Turmeric: "ochre", Cream: "cream", Brass: "brass", "Prussian blue": "blue", Steel: "steel" };

export interface Item { product: Product; prices: Record<string, { tiers: PriceTier[]; low30: Money | null; stock: number }>; rating: { average_tenths: number; count: number } | null; rate: number; since: string }
export const items: Item[] = LIST.map((p, index) => {
  const [shape, a, b, ground] = p.art;
  const colours = [...new Set(p.v.map((v) => SWATCH[Object.values(v[1])[0] ?? ""]).filter((c): c is MaterialName => !!c && c !== a))];
  const prices: Item["prices"] = {};
  const variants = p.v.map(([suffix, options, rupees, stock, grams, low]) => {
    const id = uid(`v-${p.sku}-${suffix}`), pack = p.pack ?? 1;
    prices[id] = { tiers: [{ min_quantity: 1, unit: inr(rupees) }], low30: low ? inr(low) : null, stock };
    return { id, sku: `${p.sku}-${suffix}`, title: Object.values(options).join(", "), options, barcode: `890${String(1000000000 + index * 7919 + rupees).slice(0, 10)}`, weight_grams: grams, pack_size: pack, active: true };
  });
  return {
    rate: p.tax === "gst_5" ? 500 : p.hsn === "7418" || p.hsn === "6912" ? 1200 : 1800, since: ago(200 - index * 6), rating: p.rating ? { average_tenths: p.rating[0], count: p.rating[1] } : null, prices,
    product: {
      id: uid(`p-${p.slug}`), slug: p.slug, title: p.title, brand: p.brand ?? "Lohar Kitchen", description: [{ type: "paragraph", text: p.text }, { type: "list", items: p.points }],
      category_ids: p.cats.map((c) => uid(`cat-${c}`)), attributes: p.attrs,
      media: [picture(p.slug, p.alt, shape, a, b, ground, 0), picture(p.slug, p.alt, shape, a, b, ground, 1), picture(p.slug, p.alt, shape, a, b, ground, 2), ...colours.map((c) => picture(`${p.slug}-${c}`, `${p.alt}, in another colour`, shape, c, b, ground, 0))],
      variants, state: "active", hsn: p.hsn ?? null, tax_class: p.tax ?? "gst_18", country_of_origin: "India", maker: p.maker ?? "Lohar Kitchen Works, Kolhapur", updated_at: ago(index % 14, index * 13),
    },
  };
});
const draft = structuredClone(items[0]) as Item;
draft.product = { ...draft.product, id: uid("p-draft"), slug: "paniyaram-pan", title: "Paniyaram pan, 12 holes", state: "draft", media: [], variants: [{ ...draft.product.variants[0], id: uid("v-draft"), sku: "PANI-12", title: "12 holes", options: { Size: "12 holes" }, barcode: null, weight_grams: null, pack_size: 1, active: true }] };
draft.prices = { [uid("v-draft")]: { tiers: [], low30: null, stock: 0 } }; draft.rating = null;
items.push(draft);

export const theme: Theme = { accent: "#0b4a7a", font: "anek", radius: 6, mode: "auto", density: "comfortable" };
export const legal: ShopInfo["legal"] = { business_name: "Lohar Kitchen Private Limited", address: "Unit 4, Example Industrial Estate, Hadapsar, Pune, Maharashtra 411013", gstin: gst("27AAACL1234C1Z"), support_email: "help@lohar.example.test", support_phone: "020 5550 0142", grievance_officer: "Grievance desk, grievance@lohar.example.test" };
const mediaOf = (slug: string) => items.find((i) => i.product.slug === slug)?.product.media[0] ?? null;
export const shop: Omit<ShopInfo, "theme_css" | "categories" | "sign_in"> = {
  name: "Lohar Kitchen", tagline: "Iron, brass and clay for the everyday kitchen", logo: null, currency: "INR", locale: "en-IN", theme, legal, payment_methods: ["test", "razorpay", "cod"],
  home: [
    { type: "hero", title: "Iron that outlasts the stove", text: "Cast in Kolhapur, seasoned with groundnut oil, and heavy enough to notice. A good tawa is bought once.", media: mediaOf("deep-kadai"), link: "/c/cookware", link_label: "See the cookware" },
    { type: "products", title: "In the kitchen this week", category_id: null, limit: 7 },
    { type: "categories", title: "Every shelf in the shop" },
    { type: "products", title: "Light the evening", category_id: uid("cat-lamps"), limit: 4 },
    { type: "text", blocks: [{ type: "heading", text: "Ask us before you buy" }, { type: "paragraph", text: "Not sure which size fits your stove? Write to help@lohar.example.test with the width of your burner. We answer on working days, before six." }] },
  ],
};

export const locations: Location[] = [
  { id: uid("loc-pune"), name: "Pune warehouse", pincode: "411013", state_code: "27", active: true },
  { id: uid("loc-kolhapur"), name: "Kolhapur works", pincode: "416003", state_code: "27", active: true },
];
export const priceLists: PriceList[] = [
  { id: uid("pl-base"), name: "Shop prices", currency: "INR", kind: "base", tax_inclusive: true, active: true },
  { id: uid("pl-hotel"), name: "Hotels and canteens 2026", currency: "INR", kind: "contract", tax_inclusive: false, active: true },
];
const hundred = (n: number) => Math.round(n / 1000) * 1000;
export const contract: Record<string, PriceTier[]> = {};
for (const i of items) for (const v of i.product.variants) {
  const base = i.prices[v.id]?.tiers[0]?.unit.amount; if (!base) continue;
  contract[v.id] = [{ min_quantity: 1, unit: paise(hundred(base * 0.72)) }, { min_quantity: 24, unit: paise(hundred(base * 0.68)) }, { min_quantity: 60, unit: paise(hundred(base * 0.64)) }];
}
const yearEnd = new Date(Date.now() + 9 * DAY); yearEnd.setHours(23, 59, 0, 0);
export const promotions: Promotion[] = [
  { id: uid("promo-1"), name: "Year end cookware offer", code: null, kind: "percent", percent_bp: 1000, amount: null, min_total: null, category_ids: [uid("cat-tawas"), uid("cat-kadais")], product_ids: [], starts_at: ago(3), ends_at: yearEnd.toISOString(), max_uses: null, uses: 214, active: true },
  { id: uid("promo-2"), name: "First order", code: "WELCOME100", kind: "amount", percent_bp: null, amount: inr(100), min_total: inr(999), category_ids: [], product_ids: [], starts_at: ago(90), ends_at: null, max_uses: 5000, uses: 1312, active: true },
  { id: uid("promo-3"), name: "Diwali lamps", code: "DEEPAM", kind: "percent", percent_bp: 1500, amount: null, min_total: null, category_ids: [uid("cat-lamps")], product_ids: [], starts_at: ago(70), ends_at: ago(40), max_uses: null, uses: 648, active: false },
];

const PEOPLE: [string, string, string, string, string][] = [
  ["Asha R.", "Pune", "27", "411001", "4 Example Lane"], ["Imran S.", "Hyderabad", "36", "500034", "12 Sample Road"], ["Meera P.", "Ahmedabad", "24", "380009", "7 Specimen Society"],
  ["Joseph D.", "Kochi", "32", "682016", "21 Placeholder Street"], ["Kavya N.", "Bengaluru", "29", "560038", "3 Model Layout"], ["Tenzin L.", "Gangtok", "11", "737101", "9 Demo Hill"],
  ["Farah K.", "Lucknow", "09", "226001", "18 Trial Marg"], ["Dev M.", "Kolkata", "19", "700019", "5 Mock Terrace"],
];
export const addressOf = (i: number): Address => { const [name, city, state_code, pincode, line1] = PEOPLE[i % PEOPLE.length] ?? PEOPLE[0] as (typeof PEOPLE)[number]; return { name, phone: `98765${String(43210 + i * 11).slice(0, 5)}`, line1, line2: null, city, state_code, pincode }; };
const emailOf = (i: number) => `${(addressOf(i).name.split(" ")[0] ?? "buyer").toLowerCase()}@example.test`;

export const organisations: Organisation[] = [
  { id: uid("org-1"), name: "Hotel Sahyadri", gstin: gst("27AABCS1429B1Z"), state: "active", kind: "buyer", phone: "9876500001", price_list_id: uid("pl-hotel"), credit_limit: inr(500000), credit_used: inr(186400), terms_days: 30, minimum_order: inr(10000) },
  { id: uid("org-2"), name: "Udupi Canteens", gstin: gst("29AAGCU5678K1Z"), state: "pending", kind: "buyer", phone: "9876500002", price_list_id: null, credit_limit: inr(0), credit_used: inr(0), terms_days: 0, minimum_order: null },
  { id: uid("org-3"), name: "Kolhapur Castings", gstin: gst("27AADCK9012M1Z"), state: "active", kind: "supplier", phone: "9876500003", price_list_id: null, credit_limit: inr(0), credit_used: inr(0), terms_days: 45, minimum_order: null },
  { id: uid("org-4"), name: "Paper Lantern Cafés", gstin: null, state: "suspended", kind: "buyer", phone: null, price_list_id: uid("pl-hotel"), credit_limit: inr(100000), credit_used: inr(98200), terms_days: 15, minimum_order: null },
];
export const members: Record<string, Member[]> = {
  [uid("org-1")]: [
    { id: uid("mem-1"), customer_id: uid("cust-trade"), email: "kitchen@sahyadri.example.test", name: "Ravi (kitchen store)", role: "admin", order_limit: null },
    { id: uid("mem-2"), customer_id: uid("cust-trade2"), email: "buyer@sahyadri.example.test", name: "Nila (purchase)", role: "buyer", order_limit: inr(50000) },
  ],
  [uid("org-3")]: [{ id: uid("mem-3"), customer_id: uid("cust-supply"), email: "works@castings.example.test", name: "Works office", role: "admin", order_limit: null }],
  [uid("org-4")]: [{ id: uid("mem-4"), customer_id: uid("cust-cafe"), email: "cafe@lantern.example.test", name: "Café office", role: "admin", order_limit: null }],
};

const STATES: OrderState[] = ["paid", "paid", "fulfilling", "completed", "completed", "completed", "payment_pending", "completed", "cancelled", "completed", "refunded", "paid"];
export const orders: Order[] = [];
/** Its buyer went to the bank, and the bank took the money back. */
export const DISPUTED = uid("order-35");
let number = 20418;
export const nextNumber = () => `LK-${++number}`;
for (let i = 0; i < 46; i++) {
  const trade = i === 1 || i === 14 || i === 27;
  const state: OrderState = i === 1 ? "awaiting_approval" : trade ? "completed" : STATES[i % STATES.length] ?? "paid";
  const picks = Array.from({ length: trade ? 4 : 1 + (i % 3) }, (_, n) => items[(i * 5 + n * 3) % 26]).filter((x): x is Item => !!x);
  const lines = picks.map((item, n) => {
    const v = item.product.variants[(i + n) % item.product.variants.length] ?? item.product.variants[0]; if (!v) throw new Error("no variant");
    const quantity = trade ? 24 + n * 12 : v.pack_size * (1 + (i % 2)), unit = trade ? contract[v.id]?.[1]?.unit ?? inr(1) : item.prices[v.id]?.tiers[0]?.unit ?? inr(1), total = unit.amount * quantity;
    const tax = trade ? Math.round((total * item.rate) / 10000) : Math.round((total * item.rate) / (10000 + item.rate));
    const sent = ["completed", "refunded"].includes(state) ? quantity : 0;
    return { variant_id: v.id, sku: v.sku, title: `${item.product.title}, ${v.title}`, hsn: item.product.hsn, quantity, unit, total: paise(total), tax: paise(tax), tax_rate_bp: item.rate, dispatched: sent, returned: state === "refunded" ? quantity : 0 };
  });
  const subtotal = lines.reduce((n, l) => n + l.total.amount, 0), tax = lines.reduce((n, l) => n + l.tax.amount, 0);
  const shipping = !trade && subtotal < 99900 ? 7900 : 0, total = subtotal + shipping + (trade ? tax : 0);
  const placed = ago(i < 5 ? 0 : (i - 4) * 0.72, 12 + i * 23), address = trade ? { name: "Hotel Sahyadri", phone: "9876500001", line1: "Kitchen stores, 1 Example Ghat Road", line2: null, city: "Lonavala", state_code: "27", pincode: "410401" } : addressOf(i);
  const method = trade ? "credit" as const : i % 4 === 2 ? "cod" as const : "razorpay" as const;
  const shipped = lines.map((l) => ({ variant_id: l.variant_id, quantity: l.quantity }));
  const id = uid(`order-${i}`), sent = ["completed", "refunded"].includes(state) || state === "fulfilling" && i % 2 === 0;
  if (state === "fulfilling" && sent) for (const l of lines) l.dispatched = l.quantity;
  // Two cancelled orders wait for money that the gateway refused to return: one for each browser project.
  const refused = i === 20 || i === 32;
  orders.push({
    id, number: `LK-${20418 - i}`, state, placed_at: placed, lines,
    steps: [...lines.map((l) => ({ kind: trade ? "contract" as const : "base" as const, variant_id: l.variant_id, label: trade ? "Contract price" : "Shop price", amount: l.total })), { kind: "shipping", variant_id: null, label: shipping ? "Delivery" : "Delivery, free above ₹999", amount: paise(shipping) }, ...(trade ? [{ kind: "tax" as const, variant_id: null, label: "GST", amount: paise(tax) }] : [])],
    subtotal: paise(subtotal), discount: paise(0), shipping_cost: paise(shipping), tax: paise(tax), total: paise(total), refunded: paise(state === "refunded" ? total : 0),
    payment_method: method, payment_state: state === "refunded" ? "refunded" : ["payment_pending", "awaiting_approval"].includes(state) || (method === "cod" && state !== "completed") ? "pending" : state === "cancelled" && !refused ? "none" : "paid",
    // Nobody approves an order of their own, so the one that waits is from the other member.
    email: i === 1 ? "buyer@sahyadri.example.test" : trade ? "kitchen@sahyadri.example.test" : emailOf(i), shipping: address, billing: null, gstin: trade ? gst("27AABCS1429B1Z") : null, po_number: trade ? `HS/2026/${140 - i}` : null, organisation: trade ? { id: uid("org-1"), name: "Hotel Sahyadri" } : null,
    shipments: sent ? [{ id: uid(`ship-${i}`), carrier: "Example Couriers", tracking: `EX${7300000 + i * 137}IN`, lines: shipped, dispatched_at: ago(Math.max(0, (i - 5) * 0.72)), delivered_at: state === "fulfilling" ? null : ago(Math.max(0, (i - 7) * 0.72)) }] : [],
    returns: i === 7 || i === 9 ? [{ id: uid(`ret-${i}`), state: i === 7 ? "requested" : "approved", reason: i === 7 ? "The pan arrived with a crack near the handle." : "Ordered the wrong size.", lines: shipped.slice(0, 1).map((l) => ({ ...l, quantity: 1 })), refund: null, created_at: ago(1, i * 40) }] : [],
    refused_refunds: refused ? [{ payment_id: uid(`pay-${id}`), amount: paise(total) }] : [],
    events: [{ at: placed, text: "Order placed", actor: trade ? "Nila (purchase)" : "Shopper" }, ...(state === "paid" || sent ? [{ at: placed, text: method === "cod" ? "Cash on delivery chosen" : trade ? "Put on credit account" : "Payment received", actor: "Lynerrum" }] : []), ...(sent ? [{ at: ago(Math.max(0, (i - 5) * 0.72)), text: "Dispatched with Example Couriers", actor: "Asha (owner)" }] : []), ...(refused ? [{ at: placed, text: "Order cancelled: Out of stock at the works", actor: "Asha (owner)" }, { at: placed, text: "The gateway refused the refund", actor: "system" }] : [])],
  });
}
orders.sort((a, b) => b.placed_at.localeCompare(a.placed_at));

export const customers: Customer[] = [
  ...PEOPLE.map((_, i) => { const mine = orders.filter((o) => o.email === emailOf(i) && o.state !== "cancelled"); return { id: uid(`cust-${i}`), email: emailOf(i), name: addressOf(i).name, phone: addressOf(i).phone, created_at: ago(30 + i * 21), orders: mine.length, spent: paise(mine.reduce((n, o) => n + o.total.amount - o.refunded.amount, 0)), organisation_id: null, marketing_consent: i % 3 === 0 }; }),
  { id: uid("cust-trade"), email: "kitchen@sahyadri.example.test", name: "Ravi (kitchen store)", phone: "9876500001", created_at: ago(400), orders: 3, spent: inr(412300), organisation_id: uid("org-1"), marketing_consent: false },
  { id: uid("cust-trade2"), email: "buyer@sahyadri.example.test", name: "Nila (purchase)", phone: null, created_at: ago(300), orders: 0, spent: inr(0), organisation_id: uid("org-1"), marketing_consent: false },
  { id: uid("cust-supply"), email: "works@castings.example.test", name: "Works office", phone: null, created_at: ago(380), orders: 0, spent: inr(0), organisation_id: uid("org-3"), marketing_consent: false },
  { id: uid("cust-cafe"), email: "cafe@lantern.example.test", name: "Café office", phone: null, created_at: ago(260), orders: 0, spent: inr(0), organisation_id: uid("org-4"), marketing_consent: false },
];

const SAID: [number, string, string][] = [
  [5, "Even heat, no fuss", "Made about forty dosas in the first week. The first two stuck, then none did. It is heavy, so keep it on the stove."],
  [4, "Good, but plan the space", "Cooks beautifully on induction. It does not fit my dish rack, so I dry it on the burner."],
  [5, "Same as the one at home", "Arrived on the promised day, packed in straw board. The seasoning was already smooth."],
  [3, "Handle gets hot", "Works well. The handle heats up after ten minutes, so you need a cloth."],
  [5, "Worth the weight", "Bought the big size for a family of six and it has replaced two other pans."],
];
export const reviews: (FullReview & { slug: string })[] = items.slice(0, 27).flatMap((item, i) => SAID.slice(0, 2 + (i % 4)).map(([rating, title, text], n) => ({
  id: uid(`rev-${i}-${n}`), slug: item.product.slug, product_id: item.product.id, reason: null, state: i < 3 && n === 0 && i > 0 ? "pending" as const : "published" as const, rating, title: i % 2 && n === 0 ? "Exactly as described" : title,
  text: i === 0 ? text : ["Well made and well packed. I would buy it again.", "Good quality for the price. The colour is a little darker than the picture.", "Delivered on time. My mother approves, which is rare.", "Does the job. The edges could be smoother."][n % 4] ?? text,
  author: addressOf(i + n).name, verified_purchase: true, created_at: ago(3 + i * 2 + n * 9), reply: n === 3 ? "Thank you. We now pack a cotton sleeve with every pan." : null,
})));

export const PERMISSIONS = ["catalog:read", "catalog:write", "stock:read", "stock:write", "prices:read", "prices:write", "orders:read", "orders:write", "orders:refund", "customers:read", "customers:write", "trade:read", "trade:write", "reports:read", "reports:export", "settings:read", "settings:write", "staff:manage", "webhooks:manage", "extensions:manage"];
export const staff: Staff[] = [
  { id: uid("staff-1"), email: "asha@example.test", name: "Asha (owner)", permissions: PERMISSIONS, two_factor: true, active: true, last_seen_at: ago(0, 4) },
  { id: uid("staff-2"), email: "packer@example.test", name: "Bilal (packing)", permissions: ["orders:read", "orders:write", "stock:read", "catalog:read"], two_factor: false, active: true, last_seen_at: ago(0, 95) },
  { id: uid("staff-3"), email: "books@example.test", name: "Leela (accounts)", permissions: ["orders:read", "reports:read", "reports:export", "trade:read"], two_factor: true, active: true, last_seen_at: ago(2) },
  { id: uid("staff-4"), email: "season@example.test", name: "Season helper", permissions: ["orders:read"], two_factor: false, active: false, last_seen_at: ago(48) },
];
export const webhooks: Webhook[] = [
  { id: uid("wh-1"), url: "https://books.example.test/hooks/lynerrum", events: ["order.paid", "order.refunded"], active: true, last_status: 200, failures: 0 },
  { id: uid("wh-2"), url: "https://warehouse.example.test/lynerrum", events: ["order.paid", "stock.low"], active: true, last_status: 503, failures: 4 },
];
export const extensions: Extension[] = [{ id: uid("ext-1"), name: "Buy three jars, save 5%", hook: "discount", active: true, on_error: "allow", size_bytes: 48_212, updated_at: ago(12), last_error: null }, { id: uid("ext-2"), name: "No glass to hill pincodes", hook: "validate", active: false, on_error: "refuse", size_bytes: 31_870, updated_at: ago(2), last_error: null }];
const byAsha = `staff:${uid("staff-1")}`;
export const transfers: Record<string, OrganisationPayment[]> = {
  [uid("org-1")]: [
    { id: uid("pay-2"), amount: inr(60000), reference: "UTR 000142", order_id: null, recorded_by: byAsha, created_at: ago(20), reversed: null },
    { id: uid("pay-1"), amount: inr(6000), reference: "UTR 000139", order_id: null, recorded_by: byAsha, created_at: ago(34), reversed: { at: ago(33), by: byAsha, reason: "One zero was missing." } },
  ],
};
/** Which products each supplier sends. */
export const supplies: Record<string, string[]> = { [uid("org-3")]: items.slice(0, 2).map((i) => i.product.id) };
export const supply: SupplyOrder[] = [0, 1, 2].map((i) => ({ id: uid(`sup-${i}`), order_number: `LK-${20416 - i * 3}`, state: i === 2 ? "dispatched" : "new", lines: [{ sku: "KADAI-5L", title: "Deep kadai, cast iron, 5 litre", quantity: 2 + i }], ship_to: addressOf(i + 2), placed_at: ago(i, 80) }));

export const plans: Plan[] = [
  { code: "trial", name: "Trial", monthly: inr(0), limits: { products: 50, staff: 2, orders_per_month: 50, storage_bytes: 100_000_000, api_requests_per_day: 1000 }, modules: ["store", "desk"] },
  { code: "shop", name: "Shop", monthly: inr(1499), limits: { products: 2000, staff: 5, orders_per_month: 1000, storage_bytes: 5_000_000_000, api_requests_per_day: 50_000 }, modules: ["store", "desk"] },
  { code: "trade", name: "Trade", monthly: inr(4999), limits: { products: 20000, staff: 25, orders_per_month: 10000, storage_bytes: null, api_requests_per_day: null }, modules: ["store", "desk", "trade", "extensions"] },
];
export const tenants: Tenant[] = ([["lohar", "Lohar Kitchen", "trade", "active", 512, 27, 4], ["neelkanth-books", "Neelkanth Books", "shop", "active", 188, 1430, 3], ["terra-studio", "Terra Studio", "shop", "active", 41, 96, 2], ["monsoon-outfitters", "Monsoon Outfitters", "trade", "suspended", 0, 612, 6], ["little-press", "Little Press", "trial", "active", 3, 12, 1], ["old-market", "Old Market", "shop", "closing", 0, 204, 1]] as const)
  .map(([slug, name, plan, state, o, p, st], i) => ({ id: uid(`tenant-${slug}`), slug, name, plan, cell: i % 3 ? "in-west-1" : "in-west-2", state, domains: i % 2 ? [`${slug}.lynerrum.example.test`] : [`${slug}.lynerrum.example.test`, `shop.${slug}.example.test`], created_at: ago(420 - i * 61), usage: { orders_30_days: o, products: p, staff: st, storage_bytes: p * 412_000, api_requests_today: o * 7 }, delete_after: state === "closing" ? ahead(23) : null, pending_domains: i === 2 ? [`shop.${slug}.example.test`] : [] }));
