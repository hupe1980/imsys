import { cleanup } from "@testing-library/react";
import { afterEach } from "vitest";
import { speakChosen } from "./words";

// jsdom's browser speaks English.
speakChosen();

afterEach(() => {
  cleanup();
  localStorage.clear();
  sessionStorage.clear();
  window.location.hash = "";
});
