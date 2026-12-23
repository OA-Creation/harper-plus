import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vitest/config';

export default defineConfig({
	plugins: [sveltekit()],
	resolve: { conditions: ['browser'] },
	test: {
		environment: 'jsdom',
		// Node 25 and later have an empty localStorage that hides the one of jsdom.
		execArgv: ['--no-experimental-webstorage'],
		setupFiles: './vitest-setup.ts',
		include: ['src/**/*.test.ts'],
	},
});
