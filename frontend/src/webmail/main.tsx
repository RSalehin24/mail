import { createRoot } from 'react-dom/client';
import { WebmailApp } from './WebmailApp';
import { applyStoredMode } from '../theme';
import '../styles.css';
import './webmail.css';

applyStoredMode();
createRoot(document.getElementById('root')!).render(<WebmailApp/>);
