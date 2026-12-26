import { startSession } from "./api";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./app.css";

void startSession(() => {
  const root = createRoot(document.getElementById("root")!);
  root.render(<App />);
  return () => root.unmount();
}).catch(() => {
  createRoot(document.getElementById("root")!).render(
    <main role="alert" className="empty">
      <h2>Duma could not load your account.</h2>
      <button onClick={() => window.location.reload()}>Try again</button>
    </main>,
  );
});
