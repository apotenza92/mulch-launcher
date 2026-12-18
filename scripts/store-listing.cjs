// Print a browser expression for the English Partner Center draft.
// It fills the text and identifies the file inputs for changed listing artwork.
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");
const root = path.resolve(__dirname, "..");
const dir = "packaging/store/listing";
const previous = process.argv[2];
if (!previous) throw Error("Pass the Git tag of the live Store version");
const version = fs.readFileSync(path.join(root, "Cargo.toml"), "utf8").match(/^version = "(.+)"/m)[1];
const source = fs.readFileSync(path.join(root, dir, "listing.md"), "utf8").replaceAll("\r\n", "\n");
function section(name) {
  const value = source.split("\n## " + name + "\n")[1]?.split("\n## ")[0].trim();
  if (!value) throw Error("Missing listing section " + name);
  return value;
}
const changed = execFileSync("git", ["diff", "--name-only", "refs/tags/" + previous, "--", dir],
  { cwd: root, encoding: "utf8" }).split(/\r?\n/);
const images = ["library-light", "library-dark", "app-tile-300", "app-tile-150", "app-tile-71"]
  .filter(name => changed.includes(dir + "/" + name + ".png"))
  .map(name => ({ name, file: path.join(root, dir, name + ".png") }));

function prepareListing({ fields, images }) {
  if (location.origin !== "https://partner.microsoft.com" ||
      !/\/products\/9N541CCDWDQH\/submissions\/\d+\/listings$/.test(location.pathname) ||
      !document.body.innerText.includes("MulchLauncher | Store listing - English (United States)")) {
    throw Error("Open the English (United States) MulchLauncher draft");
  }
  const inputs = Object.entries(fields).map(([id, value]) => {
    const input = document.getElementById(id);
    if (!input || input.disabled || value.length > input.maxLength) throw Error("Check " + id);
    return { input, value };
  });
  for (const { input, value } of inputs) {
    if (input.value === value) continue;
    input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
  }
  return images.map(({ name, file }) => {
    const size = name.split("-").pop();
    const locator = name.startsWith("library-")
      ? ".logo-upload-section:visible .asset-card:has(he-icon[name=add]) input[type=file] >> nth=0"
      : '.asset-card:has-text("' + size + ' x ' + size + '") input[type=file]';
    return { action: "upload", locator, paths: [file] };
  });
}

const fields = {
  "description-required": section("Description"),
  releaseNotes: section("Release notes (" + version + ")"),
};
console.log("(" + prepareListing.toString() + ")(" + JSON.stringify({ fields, images }) + ")");
