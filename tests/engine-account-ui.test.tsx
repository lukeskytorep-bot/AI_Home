import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {act} from 'react';
import {createRoot,type Root} from 'react-dom/client';
import {Client} from '../src/ipc/client';
import type {Request,Response,Transport} from '../src/domain/types';
import {ChannelsPanel} from '../src/ui/ChannelsPanel';
import {SkillsPanel} from '../src/ui/SkillsPanel';

let root:Root,host:HTMLDivElement,requests:Request[];
const account={id:'mail',label:'My mailbox',address:'resident@example.test',imapHost:'imap.example.test',
  smtpHost:'smtp.example.test',hasCredential:true,enabled:false,allowSend:true};
const transport:Transport={mode:'desktop',subscribe:async()=>()=>{},
  async dispatch<T>(r:Request):Promise<Response<T>>{
    requests.push(r);let result:unknown;
    switch(r.command){
      case 'passport.get':result={exists:false,passport:null};break;
      case 'email.account.list':result={items:[account]};break;
      case 'email.account.save':result={account};break;
      case 'profile.list':result={items:[{id:'p',displayName:'Resident',status:'ready',mode:'standard'}],nextCursor:''};break;
      case 'autonomous.instance.list':throw Error('optional service unavailable');
      case 'skills.list':result={items:[{id:'skill',name:'Read the news',description:'Read only',instructions:'Summarize',
        instructionsSha256:'a'.repeat(64),source:'user',grantedCapabilities:[],requestedCapabilities:[],enabled:false}]};break;
      default:result={items:[]};
    }
    return {contractVersion:1,requestId:r.requestId,ok:true,result:result as T};
  }};
beforeEach(()=>{
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT',true);requests=[];
  host=document.createElement('div');document.body.append(host);root=createRoot(host);
});
afterEach(async()=>{await act(async()=>root.unmount());host.remove();vi.unstubAllGlobals();});
async function click(label:string){await act(async()=>{
  const b=[...host.querySelectorAll('button')].find(x=>x.textContent===label);
  expect(b).toBeTruthy();b!.click();
});}
async function fill(el:HTMLInputElement,value:string){await act(async()=>{
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value')!.set!.call(el,value);
  el.dispatchEvent(new Event('input',{bubbles:true}));
});}
it('edits the existing mailbox, preserves its disabled state and keeps a blank password out of the request',async()=>{
  await act(async()=>root.render(<ChannelsPanel client={new Client(transport)} locale="en" desktop profileId="p"/>));
  await click('Edit');
  const label=[...host.querySelectorAll('input')].find(x=>x.value==='My mailbox')!;
  await fill(label,'Updated mailbox');
  await click('Save account');
  const saved=requests.find(r=>r.command==='email.account.save')!;
  expect(saved).toMatchObject({profileId:'p',payload:{accountId:'mail',label:'Updated mailbox',enabled:false}});
  expect(saved.payload).not.toHaveProperty('appPassword');
  expect(requests.some(r=>r.command==='email.account.delete')).toBe(false);
});
it('sends an explicit replacement password only on save and clears the password field',async()=>{
  await act(async()=>root.render(<ChannelsPanel client={new Client(transport)} locale="en" desktop profileId="p"/>));
  await click('Edit');
  const password=host.querySelector<HTMLInputElement>('input[type=password]')!;
  await fill(password,'replacement');
  await click('Save account');
  expect(requests.find(r=>r.command==='email.account.save')?.payload).toMatchObject({accountId:'mail',appPassword:'replacement'});
  expect(password.value).toBe('');
});
it('keeps the Skills page usable when the optional Autonomous listing fails',async()=>{
  await act(async()=>root.render(<SkillsPanel client={new Client(transport)} locale="en" desktop initialProfileId="p"/>));
  expect(host.textContent).toContain('Read the news');
  expect(requests.find(r=>r.command==='skills.list')?.profileId).toBe('p');
});
