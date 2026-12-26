import { startSession } from "./api";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./app.css";

void startSession(() => {
  const root = createRoot(document.getElementById("root")!);
  root.render(<App />);
  return () => root.unmount();
});
