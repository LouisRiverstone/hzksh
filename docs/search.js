// The search box: every word typed must be in a section's title or text.
// A word in the title or the section's id ranks first, then how often the
// words appear. The index above is generated with the site; nothing is
// sent anywhere.
(function () {
  const box = document.getElementById("search");
  const list = document.getElementById("results");
  if (!box || !list) return;
  const entries = INDEX.map((e) => ({
    ...e,
    title: e.t.toLowerCase(),
    id: (e.u.split("#")[1] || "").replace(/-/g, " "),
    text: e.x.toLowerCase(),
  }));
  function times(text, word) {
    let count = 0;
    for (let at = text.indexOf(word); at >= 0 && count < 5; at = text.indexOf(word, at + word.length)) count++;
    return count;
  }
  function rank(e, words) {
    return words.reduce(
      (sum, w) => sum + (e.title.includes(w) || e.id.includes(w) ? 10 : 0) + times(e.text, w),
      0,
    );
  }
  function excerpt(text, word) {
    const at = text.toLowerCase().indexOf(word);
    const start = Math.max(0, at - 40);
    return (start > 0 ? "…" : "") + text.slice(start, start + 140) + "…";
  }
  function show() {
    const words = box.value.toLowerCase().split(/\s+/).filter(Boolean);
    list.replaceChildren();
    if (!words.length) {
      list.hidden = true;
      return;
    }
    const found = entries
      .filter((e) => words.every((w) => e.title.includes(w) || e.text.includes(w)))
      .map((e) => ({ e, rank: rank(e, words) }))
      .sort((a, b) => b.rank - a.rank)
      .slice(0, 12);
    list.hidden = false;
    if (!found.length) {
      const item = document.createElement("li");
      item.textContent = (list.dataset.empty || "Nothing matches") + " " + box.value;
      list.append(item);
      return;
    }
    for (const { e } of found) {
      const item = document.createElement("li");
      const link = document.createElement("a");
      link.href = e.u;
      const title = document.createElement("strong");
      title.textContent = e.t;
      const page = document.createElement("span");
      page.textContent = e.p === e.t ? "" : " · " + e.p;
      const text = document.createElement("small");
      text.textContent = excerpt(e.x, words[0]);
      link.append(title, page, text);
      item.append(link);
      list.append(item);
    }
  }
  box.addEventListener("input", show);
  box.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      box.value = "";
      show();
    }
    if (event.key === "Enter") {
      const first = list.querySelector("a");
      if (first) first.click();
    }
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "/" && document.activeElement !== box) {
      event.preventDefault();
      box.focus();
    }
  });
})();
