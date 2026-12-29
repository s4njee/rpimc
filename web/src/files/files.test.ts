import { describe, expect, it } from 'vitest';
import type { FileEntry } from '../api/generated/FileEntry';
import type { ShareEntry } from '../api/generated/ShareEntry';
import { childPath, fileRow, parentOf, shareRow, size } from './model';

const share: ShareEntry = { id: 'freya-local/raid6', server: 'freya', name: 'raid6', protocol: 'nfs', remote: '/mnt/raid6' };
const video = (over: Partial<FileEntry> = {}): FileEntry => ({
  name: 'Akira.mkv',
  kind: 'video',
  size: 4.2e9,
  position_s: 0,
  duration_s: 1000,
  watched: false,
  ...over,
});

describe('files', () => {
  it('goes down and back up to the row it left', () => {
    const path = childPath(childPath('', 'anime'), 'Frieren');
    expect(path).toBe('anime/Frieren');
    expect(parentOf({ share, path })).toEqual({ place: { share, path: 'anime' }, name: 'Frieren' });
    expect(parentOf({ share, path: 'anime' })).toEqual({ place: { share, path: '' }, name: 'anime' });
    expect(parentOf({ share, path: '' })).toEqual({ place: null, name: 'freya-local/raid6' });
  });

  it('names an NFS share by its path on the server', () => {
    expect(shareRow(share)).toMatchObject({ title: '/mnt/raid6', meta: 'freya · NFS' });
    expect(shareRow({ ...share, protocol: 'smb', remote: 'Films', name: 'Films' }).title).toBe('Films');
  });

  it('offers to resume only part-watched videos', () => {
    expect(fileRow(video({ position_s: 250 }))).toMatchObject({ action: '▶ Resume 4:10', progress: 0.25 });
    expect(fileRow(video({ position_s: 10 }))).toMatchObject({ action: '▶ Play', progress: null });
    expect(fileRow(video({ position_s: 250, watched: true })).progress).toBeNull();
    expect(fileRow(video({ kind: 'folder' })).action).toBe('Open');
  });

  it('shows sizes a person can read', () => {
    expect([size(4.23e9), size(350e6), size(10)]).toEqual(['4.2 GB', '350 MB', '1 MB']);
  });
});
