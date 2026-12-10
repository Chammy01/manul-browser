const folderIcons = {
  "all": "<svg width=\"15\" height=\"15\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><rect x=\"3\" y=\"3\" width=\"7\" height=\"7\" rx=\"1\"/><rect x=\"14\" y=\"3\" width=\"7\" height=\"7\" rx=\"1\"/><rect x=\"14\" y=\"14\" width=\"7\" height=\"7\" rx=\"1\"/><rect x=\"3\" y=\"14\" width=\"7\" height=\"7\" rx=\"1\"/></svg>",
  "folder": "<svg width=\"15\" height=\"15\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z\"/></svg>"
};

function rowMarkup(bm, domain, icon, date) {
  return `
  <span class="drag-handle" title="Drag to reorder" aria-label="Drag to reorder">
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="9" cy="6" r="1"/><circle cx="15" cy="6" r="1"/><circle cx="9" cy="12" r="1"/><circle cx="15" cy="12" r="1"/><circle cx="9" cy="18" r="1"/><circle cx="15" cy="18" r="1"/></svg>
  </span>
  <span class="bm-favicon" data-favicon-host="${esc(domain === 'Local file' ? '' : domain)}" style="background: ${icon.background}; color: ${icon.color};">${esc(icon.letter)}</span>
  <a href="#" class="bm-title">${esc(bm.title)}</a>
  <span class="bm-url">${esc(bm.url)}</span>
  <span class="bm-date">${date}</span>
  <div class="bm-actions">
    <button type="button" class="bm-action-btn" data-edit="${bm.id}" title="Edit bookmark" aria-label="Edit bookmark">
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4H4a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7"/><path d="M18.5 2.5a2.121 2.121 0 0 1 3 3L12 15l-4 1 1-4 9.5-9.5z"/></svg>
    </button>
    <button type="button" class="bm-action-btn bm-action-btn--delete" data-delete="${bm.id}" title="Delete bookmark" aria-label="Delete bookmark">
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="3 6 5 6 21 6"/><path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"/><path d="M10 11v6"/><path d="M14 11v6"/></svg>
    </button>
  </div>
`;
}

const allFolders = 'all';
let folders = [];
let bookmarks = [];
let activeFolder = allFolders;
let editingBookmark;
let renamingFolder = false;
let draggedBookmark;
const dateFormat = new Intl.DateTimeFormat('en-US', {
  month: 'short', day: '2-digit', year: 'numeric',
});
const folderForm = byId('newFolderForm');
const bookmarkForm = byId('bookmarkForm');
const modal = byId('bookmarkModal');

async function refreshBookmarks() {
  const data = await request('bookmarks.list');
  folders = [{ id: allFolders, name: 'All Bookmarks' },
    { id: null, name: 'Unsorted' }, ...data.folders];
  bookmarks = data.bookmarks;
  if (!folders.some((folder) => folder.id === activeFolder)) activeFolder = allFolders;
  renderBookmarks();
}

function renderBookmarks() {
  const active = folders.find((folder) => folder.id === activeFolder);
  if (!active) return;
  byId('currentFolderTitle').textContent = active.name;
  byId('folderActions').hidden = typeof activeFolder !== 'number';
  const counts = new Map();
  for (const bookmark of bookmarks) counts.set(bookmark.folder, (counts.get(bookmark.folder) || 0) + 1);
  byId('folderList').replaceChildren(...folders.map((folder) => {
    const button = document.createElement('button');
    const all = folder.id === allFolders;
    button.type = 'button';
    button.className = 'folder-item' + (folder.id === activeFolder ? ' active' : '');
    button.innerHTML = `
      <span class="folder-item-icon">${all ? folderIcons.all : folderIcons.folder}</span>
      <span class="folder-item-name">${esc(folder.name)}</span>
      <span class="folder-count">${all ? bookmarks.length : (counts.get(folder.id) || 0)}</span>`;
    button.addEventListener('click', () => {
      activeFolder = folder.id;
      folderForm.classList.remove('open');
      renderBookmarks();
    });
    if (!all) {
      button.addEventListener('dragover', (event) => {
        if (!draggedBookmark) return;
        event.preventDefault();
        button.classList.add('drop-target');
      });
      button.addEventListener('dragleave', () => button.classList.remove('drop-target'));
      button.addEventListener('drop', (event) => {
        event.preventDefault();
        button.classList.remove('drop-target');
        if (draggedBookmark && draggedBookmark.folder !== folder.id) {
          moveBookmark(draggedBookmark, folder.id, counts.get(folder.id) || 0);
        }
      });
    }
    return button;
  }));

  const query = byId('searchInput').value.trim().toLowerCase();
  const visible = bookmarks.filter((bookmark) =>
    (activeFolder === allFolders || bookmark.folder === activeFolder)
    && (bookmark.title.toLowerCase().includes(query) || bookmark.url.toLowerCase().includes(query)));
  byId('currentFolderCount').textContent = visible.length + (visible.length === 1 ? ' item' : ' items');
  byId('emptyState').classList.toggle('visible', visible.length === 0);
  const list = byId('bookmarksList');
  list.replaceChildren(...visible.map(bookmarkRow));
  applyFavicons(list);
}

function bookmarkRow(bookmark) {
  const row = document.createElement('div');
  row.className = 'bookmark-row';
  row.draggable = true;
  const domain = host(bookmark.url);
  row.innerHTML = rowMarkup(bookmark, domain, badge(domain || bookmark.title),
    dateFormat.format(new Date(bookmark.added_at * 1000)));
  const link = row.querySelector('a');
  link.draggable = false;
  for (const type of ['click', 'auxclick']) {
    link.addEventListener(type, (event) => navigate(event, bookmark.url));
  }
  row.querySelector('[data-edit]').addEventListener('click', () => openBookmark(bookmark));
  row.querySelector('[data-delete]').addEventListener('click', () =>
    run(() => request('bookmarks.delete', { id: bookmark.id })));
  row.addEventListener('dragstart', (event) => {
    draggedBookmark = bookmark;
    event.dataTransfer.setData('text/plain', bookmark.title);
    event.dataTransfer.effectAllowed = 'move';
    row.classList.add('dragging');
  });
  row.addEventListener('dragend', () => {
    draggedBookmark = null;
    row.classList.remove('dragging');
    document.querySelectorAll('.drag-over, .drop-target').forEach((element) =>
      element.classList.remove('drag-over', 'drop-target'));
  });
  row.addEventListener('dragover', (event) => {
    if (!draggedBookmark || draggedBookmark.id === bookmark.id) return;
    event.preventDefault();
    row.classList.add('drag-over');
  });
  row.addEventListener('dragleave', () => row.classList.remove('drag-over'));
  row.addEventListener('drop', (event) => {
    event.preventDefault();
    row.classList.remove('drag-over');
    const dragged = draggedBookmark;
    if (!dragged || dragged.id === bookmark.id) return;
    const siblings = bookmarks.filter((item) => item.folder === bookmark.folder);
    const target = siblings.findIndex((item) => item.id === bookmark.id);
    const from = siblings.findIndex((item) => item.id === dragged.id);
    const bounds = row.getBoundingClientRect();
    const afterTarget = event.clientY >= bounds.top + bounds.height / 2;
    const insertion = target + Number(afterTarget);
    moveBookmark(dragged, bookmark.folder, from !== -1 && from < insertion ? insertion - 1 : insertion);
  });
  return row;
}

function moveBookmark(bookmark, folder, index) {
  run(() => request('bookmarks.move', { id: bookmark.id, folder, index }));
}

function openFolderForm(rename) {
  renamingFolder = rename;
  folderForm.querySelector('[type="submit"]').textContent = rename ? 'Save' : 'Create';
  byId('newFolderInput').value = rename ? folders.find((folder) => folder.id === activeFolder).name : '';
  folderForm.classList.add('open');
  byId('newFolderInput').focus();
}

byId('toggleAddFolderBtn').addEventListener('click', () => {
  if (folderForm.classList.contains('open') && !renamingFolder) folderForm.classList.remove('open');
  else openFolderForm(false);
});
byId('renameFolder').addEventListener('click', () => openFolderForm(true));
byId('cancelFolderBtn').addEventListener('click', () => folderForm.classList.remove('open'));
byId('deleteFolder').addEventListener('click', () => run(async () => {
  const folder = folders.find((item) => item.id === activeFolder);
  if (confirm('Delete “' + folder.name + '” and its bookmarks?')) {
    await request('bookmarks.deleteFolder', { id: folder.id });
  }
}));

folderForm.addEventListener('submit', (event) => {
  event.preventDefault();
  run(async () => {
    const name = byId('newFolderInput').value.trim();
    if (renamingFolder) await request('bookmarks.renameFolder', { id: activeFolder, name });
    else {
      const { id } = await request('bookmarks.addFolder', { name });
      activeFolder = id;
      await refreshBookmarks();
    }
    folderForm.classList.remove('open');
  });
});

function openBookmark(bookmark) {
  editingBookmark = bookmark;
  byId('modalTitle').textContent = bookmark ? 'Edit Bookmark' : 'Add Bookmark';
  byId('bmTitleInput').value = bookmark?.title || '';
  byId('bmUrlInput').value = bookmark?.url || '';
  const select = byId('bmFolderSelect');
  select.replaceChildren(...folders.filter((folder) => folder.id !== allFolders)
    .map((folder) => new Option(folder.name, folder.id ?? '')));
  select.value = bookmark ? bookmark.folder ?? '' : activeFolder === allFolders ? '' : activeFolder ?? '';
  modal.classList.add('open');
  byId('bmTitleInput').focus();
}

const importButton = byId('importBookmarksBtn');
const importLabel = byId('importBookmarksLabel');
importButton.addEventListener('click', () => run(async () => {
  importButton.disabled = true;
  importButton.setAttribute('aria-busy', 'true');
  importLabel.textContent = 'Importing...';
  try {
    const { cancelled, added, skipped, folder } = await request('bookmarks.import', undefined, null);
    if (cancelled) return;
    activeFolder = folder;
    byId('searchInput').value = '';
    folderForm.classList.remove('open');
    await refreshBookmarks();
    byId('folderList').querySelector('.active')?.classList.add('imported');
    showStatus(`Imported ${added.toLocaleString()} bookmarks. ${skipped.toLocaleString()} were already saved.`);
  } finally {
    importButton.disabled = false;
    importButton.removeAttribute('aria-busy');
    importLabel.textContent = 'Import';
  }
}));

const exportButton = byId('exportBookmarksBtn');
const exportLabel = byId('exportBookmarksLabel');
exportButton.addEventListener('click', () => run(async () => {
  exportButton.disabled = true;
  exportButton.setAttribute('aria-busy', 'true');
  exportLabel.textContent = 'Exporting...';
  try {
    const { cancelled, count } = await request('bookmarks.export', undefined, null);
    if (cancelled) return;
    showStatus(`Exported ${count.toLocaleString()} bookmarks.`);
  } finally {
    exportButton.disabled = false;
    exportButton.removeAttribute('aria-busy');
    exportLabel.textContent = 'Export';
  }
}));

byId('addBookmarkBtn').addEventListener('click', () => openBookmark());
byId('cancelModalBtn').addEventListener('click', () => modal.classList.remove('open'));
modal.addEventListener('click', (event) => {
  if (event.target === modal) modal.classList.remove('open');
});
document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape') {
    modal.classList.remove('open');
    folderForm.classList.remove('open');
  }
});
bookmarkForm.addEventListener('submit', (event) => {
  event.preventDefault();
  run(async () => {
    const value = byId('bmFolderSelect').value;
    await request('bookmarks.save', {
      id: editingBookmark?.id ?? null,
      folder: value === '' ? null : Number(value),
      title: byId('bmTitleInput').value.trim(),
      url: byId('bmUrlInput').value.trim(),
    });
    modal.classList.remove('open');
  });
});
byId('searchInput').addEventListener('input', renderBookmarks);
listeners.add(refreshBookmarks);
run(refreshBookmarks);
