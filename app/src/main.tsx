import React from 'react';
import ReactDOM from 'react-dom/client';
import App from './App';
import './index.css';
import './disk.css';
import './route.css';

function mount() {
  ReactDOM.createRoot(document.getElementById('root')!).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>
  );
}

// `?mock=1` opens the interface against a fake bridge for design review and
// screenshots. It never runs in a packaged build.
if (new URLSearchParams(window.location.search).get('mock') === '1') {
  import('./mock').then((m) => {
    m.installMockBridge();
    mount();
  });
} else {
  mount();
}
