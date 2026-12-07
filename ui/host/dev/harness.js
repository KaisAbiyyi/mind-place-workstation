// Dev harness: mounts the content inside a stand-in for the Mind Place shell.
//   ?lang=id|en   language of the content (the shell title follows it)
//   ?theme=light|dark   sets data-theme on the root, as the real shell does
import { createHttpDaemonClient, mount } from "./index.js";

const params = new URLSearchParams(window.location.search);
let locale = params.get("lang") === "en" ? "en" : "id";
let theme = params.get("theme") === "dark" ? "dark" : "light";

const target = document.getElementById("workstation");
if (target === null) {
  throw new Error("missing #workstation");
}
const handle = mount(target, createHttpDaemonClient(window.location.origin), { locale });

const words = {
  id: { title: "Workstation", lang: "ID", light: "Terang", dark: "Gelap" },
  en: { title: "Workstation", lang: "EN", light: "Light", dark: "Dark" },
};

function paint() {
  document.documentElement.dataset.theme = theme;
  document.documentElement.lang = locale;
  document.getElementById("shell-title").textContent = words[locale].title;
  document.getElementById("lang").textContent = words[locale].lang;
  document.getElementById("theme").textContent = words[locale][theme];
}

document.getElementById("lang").addEventListener("click", () => {
  locale = locale === "id" ? "en" : "id";
  handle.setLocale(locale);
  paint();
});
document.getElementById("theme").addEventListener("click", () => {
  theme = theme === "light" ? "dark" : "light";
  paint();
});
paint();
