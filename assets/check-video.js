const url = await dioxus.recv();
const video = document.createElement('video');
video.muted = true;
video.preload = 'auto';
const playable = await new Promise(resolve => {
  const timer = setTimeout(() => resolve(false), 15000);
  const finish = () => {
    clearTimeout(timer);
    resolve(!video.error && video.videoWidth > 0 && video.videoHeight > 0);
  };
  video.onloadeddata = video.onerror = finish;
  video.src = url;
});
video.onloadeddata = video.onerror = null;
video.removeAttribute('src');
video.load();
return playable;
