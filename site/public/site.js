"use strict";

// The barbell: the page arrives showing the edit, so it reads the same without this script.
const lift = document.querySelector(".lift");
const toggle = document.querySelector("#toggle");
const after = document.querySelector(".after strong");
const calm = matchMedia("(prefers-reduced-motion: reduce)").matches;
let counting;

function show(edited) {
	lift.classList.toggle("edited", edited);
	toggle.textContent = edited ? "Undo the edit" : "Make the edit";
	document.querySelector(".edit pre").classList.toggle("undone", !edited);

	cancelAnimationFrame(counting);
	const from = Number(after.textContent.replaceAll(",", ""));
	const to = Number(after.dataset[edited ? "head" : "base"].replaceAll(",", ""));
	const start = performance.now();
	const step = (now) => {
		const done = calm ? 1 : Math.min(1, Math.max(0, (now - start) / 900));
		const eased = 1 - (1 - done) ** 3;
		after.textContent = Math.round(from + (to - from) * eased).toLocaleString("en-US");
		if (done < 1) counting = requestAnimationFrame(step);
	};
	step(start);
}

toggle.hidden = false;
let touched = false;
toggle.addEventListener("click", () => {
	touched = true;
	show(!lift.classList.contains("edited"));
});

if (!calm) {
	lift.classList.add("still");
	show(false);
	after.textContent = after.dataset.base;
	cancelAnimationFrame(counting);
	lift.getBoundingClientRect();
	lift.classList.remove("still");
	setTimeout(() => touched || show(true), 1100);
}

// Copy buttons hold their text, or the selector of the element that does.
const status = document.querySelector("#status");
for (const el of document.querySelectorAll("[data-copy]")) {
	let button = el;
	if (el.tagName !== "BUTTON") {
		button = document.createElement("button");
		button.type = "button";
		button.className = el.className;
		button.dataset.copy = el.dataset.copy;
		button.textContent = el.textContent;
		el.replaceWith(button);
	}
	button.hidden = false;
	const label = button.textContent;
	let reset;
	button.addEventListener("click", async () => {
		const source = button.dataset.copy;
		const text = source.startsWith("#") ? document.querySelector(source).textContent : source;
		let message = "Copied";
		try {
			await navigator.clipboard.writeText(text);
		} catch {
			message = "Couldn’t copy";
		}
		if (!button.style.minWidth) button.style.minWidth = `${button.offsetWidth}px`;
		button.textContent = message;
		status.textContent = message;
		clearTimeout(reset);
		reset = setTimeout(() => {
			button.textContent = label;
			button.style.minWidth = "";
			status.textContent = "";
		}, 1600);
	});
}
