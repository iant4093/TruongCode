import { mount } from 'svelte';
import './app.css';
import App from './App.svelte';

const target = document.getElementById('app');
if (!target) {
  throw new Error('TruongCode desktop shell is missing its #app mount point');
}

mount(App, { target });
