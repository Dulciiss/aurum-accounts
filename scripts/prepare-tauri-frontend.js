const fs = require('fs');
const path = require('path');

const root = path.resolve(__dirname, '..');
const target = path.join(root, 'src-tauri', 'ui');
const files = ['index.html', 'style.css', 'logo.svg', 'icon.ico'];
const directories = ['css', 'js', 'assets'];

fs.mkdirSync(target, { recursive: true });
fs.rmSync(path.join(target, 'node_modules'), { recursive: true, force: true });
for (const file of files) {
    fs.copyFileSync(path.join(root, file), path.join(target, file));
}
for (const directory of directories) {
    fs.cpSync(path.join(root, directory), path.join(target, directory), { recursive: true });
}

const supabaseBundle = path.join(
    root,
    'node_modules',
    '@supabase',
    'supabase-js',
    'dist',
    'umd',
    'supabase.js'
);
const targetBundle = path.join(target, 'vendor', 'supabase.js');
fs.mkdirSync(path.dirname(targetBundle), { recursive: true });
fs.copyFileSync(supabaseBundle, targetBundle);

console.log('Prepared the Tauri frontend in src-tauri/ui.');
