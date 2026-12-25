from pathlib import Path
src=Path('android/src/download.rs').read_text()
save=Path('crates/core/src/data/save.rs').read_text()
base=save[save.index('pub fn file_name_max'):save.index('pub fn audio_ext')].rsplit('\n}',1)[0]+'\n}\n'
base+=save[save.index('#[derive(Clone, Copy'):save.index('pub fn saved_stems')].rsplit('\n}',1)[0]+'\n}\n'
s=src.replace('use crate::{sys, toast, Pages, UI};','use crate::{sys, toast};').replace('use slint::ComponentHandle;','')
s=s[:s.index('fn persist(')]+"""
type LikeCompleted = Box<dyn FnOnce(&Track,bool,&Result<(),String>)+Send>;
mod slint { pub fn invoke_from_event_loop(f:impl FnOnce()) {f()} }
fn pump(){}
fn ask(api:Arc<Api>,folder:PathBuf,naming:Naming,tracks:Vec<Track>,likes:bool){
    enqueue(api,&folder,naming,tracks,likes,crate::ORDER.load(Ordering::Acquire) as usize);
}
pub fn auto_test(){
 let t=Track{title:"test".into(),id:"abc".into(),position:None,artists:"A".into()};
 let n=||BACKLOG.with(|q|q.borrow().len());
 assert!(on_like().is_none());
 AUTO.store(true,Ordering::Release);
 on_like().unwrap()(&t,true,&Err("server".into()));assert_eq!(n(),0);
 on_like().unwrap()(&t,true,&Ok(()));assert_eq!(n(),1);
 on_like().unwrap()(&t,true,&Ok(()));assert_eq!(n(),1);
 on_like().unwrap()(&t,false,&Ok(()));assert_eq!(n(),0);
 let last=on_like().unwrap();SESSION.fetch_add(1,Ordering::AcqRel);last(&t,true,&Ok(()));assert_eq!(n(),0);
 let last=on_like().unwrap();AUTO.store(false,Ordering::Release);last(&t,true,&Ok(()));assert_eq!(n(),0);
 assert!(safe_id("плейлист/../../x").is_ascii());
}
"""+s[s.index('pub fn on_like()'):s.index('fn pump()')]+s[s.index('pub fn safe_id('):]
s=s.replace('use crate::{App, Prof};','').replace('use yamusic_core::player::{LikeCompleted, Player, Status};','')
s=s.replace('static ACCOUNT:RefCell<Option<(Arc<Api>,Player)>>=const {RefCell::new(None)};','')
s=s[:s.index('fn report(')]+'fn report(active:bool,_:usize,_:usize,text:String){if !active{*crate::RESULT.lock().unwrap()=text;}}\n'+s[s.index('pub fn cancel()'):]
s=s.replace('use yamusic_core::','use crate::yamusic_core::')
h='''
use std::sync::{Arc,Mutex,atomic::{AtomicU8,AtomicBool,Ordering}};
use std::path::{Path,PathBuf};
use std::time::Duration;
use yamusic_core::api::{Track,Api};
static ORDER:AtomicU8=AtomicU8::new(0);
static RESULT:Mutex<String>=Mutex::new(String::new());
static REQUESTS:Mutex<Vec<String>>=Mutex::new(Vec::new());
fn toast(_:impl Into<String>){}
mod sys {
 use super::*;
 pub fn music_dir()->Option<PathBuf>{Some(std::env::current_dir().unwrap().join("Music"))}
 pub fn storage_permission()->bool{true}
 pub fn cache_base()->PathBuf{std::env::current_dir().unwrap().join("cache")}
 pub fn scan_file(path:&Path){assert!(path.exists());}
}
mod yamusic_core{
 pub mod api{use super::super::*;pub static QUALITY:AtomicU8=AtomicU8::new(0);pub struct Api;
 #[derive(Clone)] pub struct Track{pub id:String,pub artists:String,pub title:String,pub position:Option<usize>}}
 pub mod config {pub fn log(_:String){}}
 pub mod data{pub mod save{
 use crate::*;
 '''+base+'''
 pub fn save_track_at_quality(_: &Api,dir:&Path,t:&Track,n:Naming,flac:bool,mp3:u8,_:&str,stop:&AtomicBool)->Result<PathBuf,String>{
 assert_eq!((flac,mp3),[(true,0),(false,0),(false,1),(false,2)][ORDER.load(Ordering::Acquire) as usize]);
 REQUESTS.lock().unwrap().push(t.id.clone());
 if t.id=="cancel"{crate::queue::cancel();assert!(stop.load(Ordering::Acquire));return Err("Stopped".into());}
 if t.id.starts_with("err"){return Err("network".into())}
 std::fs::create_dir_all(dir).unwrap();
 let p=dir.join(format!("{}.mp3",track_file_stem(t,n)));
 std::fs::write(&p,b"test").unwrap();Ok(p)
 }
 }}}
mod pages {pub fn tracks_word(n:u64)->String{n.to_string()}}
mod queue{
'''+s+'''
 pub fn busy()->bool{BUSY.load(Ordering::Acquire)}
 pub fn copy_test(){
 let d=crate::sys::music_dir().unwrap();let f=std::env::temp_dir().join(format!("rs-test-{}.mp3",std::process::id()));
 std::fs::write(&f,b"file data").unwrap();let out=move_to(&f,&d).unwrap();
 assert_eq!(std::fs::read(&out).unwrap(),b"file data");
 std::fs::write(&f,b"overwrite?").unwrap();assert!(move_to(&f,&d).is_err());assert_eq!(std::fs::read(&out).unwrap(),b"file data");std::fs::remove_file(f).unwrap();
 }
}
fn run(ids:&[&str])->Vec<String>{
 REQUESTS.lock().unwrap().clear();
 let ts=ids.iter().map(|s|Track{id:s.to_string(),title:if s.starts_with('z'){"Same".into()}else{s.to_string()},artists:"Artist".into(),position:None}).collect();
 queue::likes(Arc::new(Api),ts);
 for _ in 0..500{if !queue::busy(){return REQUESTS.lock().unwrap().clone()}std::thread::sleep(Duration::from_millis(10));}
 panic!("queue timed out")
}
fn main(){
 assert!(run(&[]).is_empty());
 assert_eq!(run(&["1","1","2","3"]),["1","2","3"]);
 assert!(run(&["1","2","3"]).is_empty());
 assert_eq!(run(&["1","cancel","4"]),["cancel"]);
 assert_eq!(run(&["1","4"]),["4"]);
 assert_eq!(run(&["err1","5"]),["err1","5"]);
 assert_eq!(run(&["err1","err2","err3","err4","err5","6"]).len(),5);
 assert_eq!(run(&["z1","z2"]),["z1","z2"]);
 assert!(run(&["z1","z2"]).is_empty());
 let items=(0..501).map(|i|format!("Дорожка{i}")).collect::<Vec<_>>();
 let refs=items.iter().map(String::as_str).collect::<Vec<_>>();
 assert_eq!(run(&refs).len(),501);assert!(run(&refs).is_empty());
 queue::auto_test();
 for (i,key) in ["Lossless","MP3-320","MP3-192","Economy"].iter().enumerate(){
    ORDER.store(i as u8,Ordering::Release);
    assert_eq!(run(&["quality"]),["quality"]); assert!(run(&["quality"]).is_empty());
    assert!(Path::new("Music/YandexMusic/Likes").join(key).join("Artist - quality.mp3").exists());
 }
 println!("ok: quality mapping, English folders, auto toggle, successful like, repeated like, unlike, stale callback and errors");
 queue::copy_test();println!("ok: empty, duplicates, skip, cancel, resume, errors, 501 songs, same titles, file move + conflict");
}
'''
Path(__import__("sys").argv[1]).write_text(h)
